use std::{collections::BTreeMap, path::PathBuf};

use axum::{
    body::Body,
    extract::{FromRequest, Multipart, Path, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::Response,
    Extension, Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    daemon::DaemonManager,
    domain::{infer_agent_category, validate_id, AgentConfig, SessionEngine, TriggerMode, MAIN_SESSION_ID},
    groups::GroupManager,
    memory::MemoryScope,
};

use super::{annotate_sessions_with_live_status, ApiError, AppState};

#[derive(Debug, Deserialize)]
pub(super) struct CreateAgentBody {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    persona: Option<String>,
    #[serde(default)]
    workflow: Option<String>,
    #[serde(default)]
    extra_skills: Vec<String>,
    #[serde(default)]
    plugins: Vec<String>,
    #[serde(default)]
    owned_projects: Vec<String>,
    #[serde(default)]
    collab_peers: Vec<String>,
    #[serde(default)]
    trigger: Option<TriggerMode>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    engine: Option<String>,
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default, alias = "acp_device_id")]
    acp_device: Option<String>,
    #[serde(default, alias = "work_dir", alias = "workspace_dir")]
    workspace: Option<String>,
    #[serde(default)]
    system_prompt: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct UpdateModelBody {
    model: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct UpdateReasoningBody {
    reasoning_effort: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct UpdateEmpowermentBody {
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    persona: Option<String>,
    #[serde(default)]
    workflow: Option<String>,
    #[serde(default, alias = "extra_skills")]
    tags: Option<Vec<String>>,
    #[serde(default)]
    plugins: Option<Vec<String>>,
    #[serde(default)]
    trigger: Option<TriggerMode>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    owned_projects: Option<Vec<String>>,
    #[serde(default)]
    collab_peers: Option<Vec<String>>,
    #[serde(default)]
    system_prompt: Option<String>,
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default, alias = "work_dir", alias = "workspace_dir")]
    workspace: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AgentModelsQuery {
    #[serde(default)]
    probe: Option<String>,
    #[serde(default)]
    refresh: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct UpdateTriggerBody {
    trigger: TriggerMode,
}


pub(crate) fn resolve_agent_device_name(
    state: &AppState,
    device_id: Option<&str>,
) -> Option<String> {
    let dev_id = crate::domain::agent::normalize_device_id(device_id)?;
    if let Some(ctx) = state
        .runtime
        .extensions()
        .remote_workspace_executor()
        .and_then(|exec| exec.device_context(&dev_id))
    {
        let trimmed = ctx.name.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    state
        .devices
        .device_name(&dev_id)
        .filter(|s| !s.trim().is_empty())
        .or(Some(dev_id))
}

const MAX_AGENT_AVATAR_BYTES: usize = 5 * 1024 * 1024;
const AGENT_AVATAR_EXTS: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("webp", "image/webp"),
    ("gif", "image/gif"),
];

fn sniff_avatar_image_type(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(("png", "image/png"));
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(("jpg", "image/jpeg"));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("gif", "image/gif"));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("webp", "image/webp"));
    }
    None
}

pub(crate) fn find_agent_avatar_file(
    agent_dir: &std::path::Path,
) -> Option<(PathBuf, &'static str, u128)> {
    for &(ext, mime) in AGENT_AVATAR_EXTS {
        let candidate = agent_dir.join(format!("avatar.{ext}"));
        if let Ok(meta) = std::fs::metadata(&candidate) {
            if meta.is_file() && meta.len() > 0 {
                let mtime_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                return Some((candidate, mime, mtime_ms));
            }
        }
    }
    None
}

pub(crate) fn agent_avatar_url(state: &AppState, agent_id: &str) -> Option<String> {
    let dir = state.runtime.agents().paths().agent_dir(agent_id);
    let (_, _, mtime_ms) = find_agent_avatar_file(&dir)?;
    Some(format!("/api/agent/{agent_id}/avatar?v={mtime_ms}"))
}

fn agent_summary_json(state: &AppState, agent: &AgentConfig) -> Value {
    let mut obj = serde_json::to_value(agent).unwrap_or_else(|_| json!({}));
    if let Some(map) = obj.as_object_mut() {
        map.insert("category".to_owned(), json!(agent.effective_category()));
        if let Some(avatar_url) = agent_avatar_url(state, &agent.id) {
            map.insert("avatar_url".to_owned(), json!(avatar_url));
        }
        if let Some(device_name) = resolve_agent_device_name(state, agent.device_id.as_deref()) {
            map.insert("device_name".to_owned(), json!(device_name));
        }
        let status = if state.runtime.is_agent_active(&agent.id) {
            "running"
        } else {
            "idle"
        };
        map.insert("status".to_owned(), json!(status));
        let sessions = state.runtime.sessions().list(&agent.id).unwrap_or_default();
        map.insert(
            "sessions".to_owned(),
            json!(annotate_sessions_with_live_status(
                &state.runtime,
                &agent.id,
                &sessions,
            )),
        );
    }
    obj
}

pub(super) async fn list_agents(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let agents = state.runtime.agents().list()?;
    let enriched: Vec<Value> = agents
        .iter()
        .map(|agent| agent_summary_json(&state, agent))
        .collect();
    Ok(Json(json!({ "agents": enriched })))
}

pub(super) async fn create_agent(
    State(state): State<AppState>,
    groups: Option<Extension<GroupManager>>,
    Json(body): Json<CreateAgentBody>,
) -> Result<Json<Value>, ApiError> {
    let id = body.id.trim().to_owned();
    validate_id(&id)?;
    let engine = match body.engine.as_deref() {
        Some(raw) => SessionEngine::parse(raw)?,
        None => SessionEngine::Api,
    };
    let plugins = normalize_plugin_ids(body.plugins);
    let category = body
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| infer_agent_category(false, &id, &plugins));
    let device_id = astmora_core::domain::normalize_device_id(body.device_id.as_deref());
    let workspace = astmora_core::domain::normalize_workspace_dir(body.workspace.as_deref());
    let collab_peers = normalize_collab_peers(&id, body.collab_peers);
    let now = Utc::now();
    let cfg = AgentConfig {
        id: id.clone(),
        name: if body.name.trim().is_empty() {
            id
        } else {
            body.name.trim().to_owned()
        },
        nickname: astmora_core::domain::agent::normalize_agent_nickname(body.nickname.as_deref()),
        is_hub: false,
        description: body.description.trim().to_owned(),
        category,
        blueprint_id: None,
        blueprint_version: None,
        permission_mode: None,
        persona: body
            .persona
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "pragmatic_owner".to_owned()),
        workflow: body
            .workflow
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "plan_implement_verify".to_owned()),
        extra_skills: body.extra_skills,
        plugins,
        trigger: body.trigger.unwrap_or(TriggerMode::EventOnly),
        owned_projects: body.owned_projects,
        collab_peers,
        model: body
            .model
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        reasoning_effort: None,
        engine,
        device_id,
        workspace,
        system_prompt: body
            .system_prompt
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        archived: false,
        created_at: now,
        updated_at: now,
    };
    state.runtime.agents().create(cfg.clone())?;
    let _ = state.runtime.sessions().load_or_create_main(&cfg.id).await;
    let explicit_acp_device =
        astmora_core::domain::normalize_acp_device_field(body.acp_device.as_deref());
    let has_explicit_acp_device = explicit_acp_device.is_some();
    let initial_acp_device = explicit_acp_device.or_else(|| cfg.device_id.clone());
    if cfg.engine != SessionEngine::Api || cfg.device_id.is_some() || has_explicit_acp_device {
        let _ = state
            .runtime
            .set_session_acp_config(
                &cfg.id,
                MAIN_SESSION_ID,
                cfg.engine.clone(),
                None,
                None,
                Some(initial_acp_device),
            )
            .await;
    }
    if let Some(Extension(groups)) = groups {
        groups.spawn_account_mesh_all_reconcile(true);
    }
    Ok(Json(
        json!({ "ok": true, "agent": agent_summary_json(&state, &cfg) }),
    ))
}

pub(super) async fn list_agent_models(
    State(state): State<AppState>,
    Extension(mesh): Extension<crate::mesh::MeshManager>,
    Extension(daemon): Extension<DaemonManager>,
    Query(query): Query<AgentModelsQuery>,
) -> Json<Value> {
    let probe_target = query
        .probe
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let force_api_refresh = query.refresh || matches!(probe_target, Some("api") | Some("all"));

    if query.refresh {
        state.llm.acp().clear_probe_cooldown();
    }

    match probe_target {
        Some("all") => {
            let ids: Vec<String> = state
                .llm
                .acp()
                .list_agents()
                .into_iter()
                .filter(|a| a.available && (query.refresh || a.models.is_empty()))
                .map(|a| a.id)
                .collect();
            let futs = ids.into_iter().map(|id| {
                let acp = state.llm.acp().clone();
                let root = state.workspace_root.clone();
                async move {
                    let _ = acp.probe_agent(&id, &root).await;
                }
            });
            futures::future::join_all(futs).await;
        }
        Some(target) if target != "api" => {
            let _ = state
                .llm
                .acp()
                .probe_agent(target, &state.workspace_root)
                .await;
        }
        _ => {}
    }

    let snapshot = state.llm.catalog_snapshot(force_api_refresh).await;
    let provider_vendors: BTreeMap<String, String> = state
        .llm
        .api()
        .store()
        .and_then(|s| s.list_providers().ok())
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.id, p.vendor))
        .collect();

    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut flat_models: Vec<String> = Vec::new();
    let mut seen_api_model_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut api_models_view: Vec<Value> = Vec::new();
    for m in &snapshot.api_models {
        if !m.enabled {
            continue;
        }
        // Compute-share proxy routes (`share.*` / `share~...`) are registered in `memory_routes`
        // for request forwarding, and emitted with friendly peer display names below via
        // `compute_share::prepare_model_catalog`. Skip them here so they never leak raw
        // `share.<node_id>%3A<provider>` channel chips or duplicate `api_models` entries.
        if m.provider_id.starts_with("share.")
            || crate::compute_share::parse_share_model_id(&m.id).is_some()
        {
            continue;
        }
        grouped
            .entry(m.provider_id.clone())
            .or_default()
            .push(m.id.clone());
        if !flat_models.contains(&m.id) {
            flat_models.push(m.id.clone());
        }
        if seen_api_model_ids.insert(m.id.clone()) {
            api_models_view.push(json!({
                "id": m.id,
                "provider_id": m.provider_id,
                "upstream_model": m.upstream_model,
                "protocol": m.protocol,
                "context_tokens": m.context_tokens,
                "vendor": provider_vendors.get(&m.provider_id).cloned().unwrap_or_default(),
            }));
        }
    }
    if !snapshot.default_model.trim().is_empty()
        && crate::compute_share::parse_share_model_id(&snapshot.default_model).is_none()
        && !flat_models.contains(&snapshot.default_model)
    {
        flat_models.insert(0, snapshot.default_model.clone());
        grouped
            .entry("default".to_owned())
            .or_default()
            .insert(0, snapshot.default_model.clone());
    }
    let (shared_groups, shared_models, shared_flat) =
        crate::compute_share::prepare_model_catalog(&state, &mesh, &daemon).await;
    for model in &shared_models {
        let model_id = model
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if model_id.is_empty() || seen_api_model_ids.insert(model_id) {
            api_models_view.push(model.clone());
        }
    }
    for id in &shared_flat {
        if !flat_models.contains(id) {
            flat_models.push(id.clone());
        }
    }
    let mut api_providers: Vec<Value> = grouped
        .into_iter()
        .map(|(id, mut models)| {
            models.sort_by_key(|m| m.to_ascii_lowercase());
            models.dedup();
            let vendor = provider_vendors.get(&id).cloned().unwrap_or_default();
            let name = if id == "default" {
                "默认".to_owned()
            } else if id == "env-default" {
                "默认渠道".to_owned()
            } else if id == crate::entitlement::OFFICIAL_GATEWAY_PROVIDER_ID {
                "官方渠道".to_owned()
            } else if !vendor.is_empty() && !vendor.eq_ignore_ascii_case(&id) {
                format!("{id} ({vendor})")
            } else {
                id.clone()
            };
            json!({ "id": id, "name": name, "vendor": vendor, "models": models })
        })
        .collect();
    api_providers.extend(shared_groups);
    let acp_agents: Vec<Value> = snapshot
        .acp_agents
        .into_iter()
        .map(|a| {
            json!({
                "id": a.id,
                "name": a.name,
                "available": a.available,
                "modes": a.modes,
                "models": a.models,
                "current_mode": a.current_mode.unwrap_or_default(),
                "current_model": a.current_model.unwrap_or_default(),
            })
        })
        .collect();
    Json(json!({
        "default_model": snapshot.default_model,
        "models": flat_models,
        "api_models": api_models_view,
        "api_providers": api_providers,
        "acp_agents": acp_agents,
        "scanning": snapshot.scanning,
    }))
}

pub(super) async fn update_agent_model(
    State(state): State<AppState>,
    Extension(mesh): Extension<crate::mesh::MeshManager>,
    Extension(daemon): Extension<DaemonManager>,
    Path(id): Path<String>,
    Json(body): Json<UpdateModelBody>,
) -> Result<Json<Value>, ApiError> {
    let mut agent = state.runtime.agents().get(&id)?;
    let trimmed = body.model.trim();
    if crate::compute_share::parse_share_model_id(trimmed).is_some() {
        let _ = crate::compute_share::ensure_share_model(
            &state,
            &mesh,
            daemon.loopback_port(),
            trimmed,
        )
        .await;
    }
    agent.model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    agent.updated_at = Utc::now();
    state.runtime.agents().save(&agent)?;
    Ok(Json(
        json!({ "ok": true, "agent": agent_summary_json(&state, &agent) }),
    ))
}

pub(super) async fn update_agent_reasoning_effort(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<UpdateReasoningBody>,
) -> Result<Json<Value>, ApiError> {
    let mut agent = state.runtime.agents().get(&id)?;
    let trimmed = body.reasoning_effort.trim();
    agent.reasoning_effort = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    agent.updated_at = Utc::now();
    state.runtime.agents().save(&agent)?;
    Ok(Json(
        json!({ "ok": true, "agent": agent_summary_json(&state, &agent) }),
    ))
}

fn normalize_plugin_ids(raw: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let norm = item.trim().to_ascii_lowercase();
        if !norm.is_empty() && !out.iter().any(|x| x == &norm) {
            out.push(norm);
        }
    }
    out
}

fn normalize_collab_peers(self_id: &str, raw: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let norm = item.trim().to_owned();
        if !norm.is_empty() && norm != self_id && !out.iter().any(|x| x == &norm) {
            out.push(norm);
        }
    }
    out
}

pub(super) async fn update_agent_empowerment(
    State(state): State<AppState>,
    groups: Option<Extension<GroupManager>>,
    Path(id): Path<String>,
    Json(body): Json<UpdateEmpowermentBody>,
) -> Result<Json<Value>, ApiError> {
    let mut agent = state.runtime.agents().get(&id)?;
    if let Some(raw_nick) = body.nickname.as_deref() {
        agent.nickname = astmora_core::domain::agent::normalize_agent_nickname(Some(raw_nick));
    }
    if let Some(cat) = body
        .category
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        agent.category = cat;
    }
    if let Some(p) = body
        .persona
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        agent.persona = p;
    }
    if let Some(w) = body
        .workflow
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        agent.workflow = w;
    }
    if let Some(tags) = body.tags {
        agent.extra_skills = tags;
    }
    if let Some(plugins) = body.plugins {
        agent.plugins = normalize_plugin_ids(plugins);
    }
    if let Some(t) = body.trigger {
        agent.trigger = t;
    }
    if let Some(desc) = body.description {
        agent.description = desc.trim().to_owned();
    }
    if let Some(projs) = body.owned_projects {
        agent.owned_projects = projs;
    }
    if let Some(peers) = body.collab_peers {
        agent.collab_peers = normalize_collab_peers(&agent.id, peers);
    }
    if let Some(raw_prompt) = body.system_prompt {
        let trimmed = raw_prompt.trim().to_owned();
        agent.system_prompt = (!trimmed.is_empty()).then_some(trimmed);
    }
    if let Some(raw_dev) = body.device_id.as_deref() {
        if !agent.is_hub {
            agent.device_id = astmora_core::domain::normalize_device_id(Some(raw_dev));
        }
    }
    if let Some(raw_ws) = body.workspace.as_deref() {
        agent.workspace = astmora_core::domain::normalize_workspace_dir(Some(raw_ws));
    }
    agent.updated_at = Utc::now();
    state.runtime.agents().save(&agent)?;
    if let Some(Extension(groups)) = groups {
        groups.spawn_account_mesh_all_reconcile(true);
    }
    Ok(Json(
        json!({ "ok": true, "agent": agent_summary_json(&state, &agent) }),
    ))
}

pub(super) async fn get_agent(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let agent = state.runtime.agents().get(&id)?;
    let sessions = state.runtime.sessions().list(&id)?;
    let hot_memory = state
        .runtime
        .memory()
        .read_hot(&MemoryScope::Agent(id.clone()))?;
    let mut agent_json = serde_json::to_value(&agent).unwrap_or_else(|_| json!({}));
    if let Some(map) = agent_json.as_object_mut() {
        map.insert("category".to_owned(), json!(agent.effective_category()));
        if let Some(avatar_url) = agent_avatar_url(&state, &id) {
            map.insert("avatar_url".to_owned(), json!(avatar_url));
        }
        if let Some(device_name) = resolve_agent_device_name(&state, agent.device_id.as_deref()) {
            map.insert("device_name".to_owned(), json!(device_name));
        }
        let status = if state.runtime.is_agent_active(&id) {
            "running"
        } else {
            "idle"
        };
        map.insert("status".to_owned(), json!(status));
    }
    Ok(Json(json!({
        "agent": agent_json,
        "sessions": annotate_sessions_with_live_status(&state.runtime, &id, &sessions),
        "hot_memory": hot_memory,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct AvatarQuery {
    #[serde(default)]
    v: Option<String>,
}

pub(super) async fn get_agent_avatar(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AvatarQuery>,
) -> Result<Response, ApiError> {
    validate_id(&id)?;
    let dir = state.runtime.agents().paths().agent_dir(&id);
    let Some((path, mime, _)) = find_agent_avatar_file(&dir) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "未设置自定义头像"));
    };
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "头像文件读取失败"))?;
    let cache_ctrl = if query.v.as_deref().map(str::trim).is_some_and(|s| !s.is_empty()) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_ctrl));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}

pub(super) async fn upload_agent_avatar(
    State(state): State<AppState>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    validate_id(&id)?;
    let mut agent = state.runtime.agents().get(&id)?;
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let raw_bytes: Vec<u8> = if content_type.starts_with("multipart/form-data") {
        let mut mp = Multipart::from_request(req, &state).await.map_err(|e| {
            ApiError::new(StatusCode::BAD_REQUEST, format!("头像表单解析失败：{e}"))
        })?;
        let mut found: Option<Vec<u8>> = None;
        while let Some(field) = mp.next_field().await.map_err(|e| {
            ApiError::new(StatusCode::BAD_REQUEST, format!("头像文件读取失败：{e}"))
        })? {
            let name = field.name().unwrap_or("").to_ascii_lowercase();
            let data = field.bytes().await.map_err(|e| {
                ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("头像体积超限或读取失败：{e}"),
                )
            })?;
            if data.is_empty() {
                continue;
            }
            if data.len() > MAX_AGENT_AVATAR_BYTES {
                return Err(ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "头像文件大小不能超过 5 MB",
                ));
            }
            if name == "file" || name == "avatar" || found.is_none() {
                found = Some(data.to_vec());
                if name == "file" || name == "avatar" {
                    break;
                }
            }
        }
        found.ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "请选择要上传的头像图片"))?
    } else {
        let bytes = axum::body::to_bytes(req.into_body(), MAX_AGENT_AVATAR_BYTES + 1)
            .await
            .map_err(|e| {
                ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("头像体积超限或读取失败：{e}"),
                )
            })?;
        if bytes.len() > MAX_AGENT_AVATAR_BYTES {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "头像文件大小不能超过 5 MB",
            ));
        }
        bytes.to_vec()
    };

    if raw_bytes.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "头像文件不能为空"));
    }
    let Some((ext, _mime)) = sniff_avatar_image_type(&raw_bytes) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "仅支持 PNG、JPG、WebP、GIF 格式图片",
        ));
    };

    let dir = state.runtime.agents().paths().agent_dir(&id);
    std::fs::create_dir_all(&dir).map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("创建智能体目录失败：{e}"),
        )
    })?;

    let target = dir.join(format!("avatar.{ext}"));
    let tmp = dir.join(format!("avatar.{ext}.tmp"));
    std::fs::write(&tmp, &raw_bytes).map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("写入头像文件失败：{e}"),
        )
    })?;
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("保存头像文件失败：{e}"),
        )
    })?;
    for &(other_ext, _) in AGENT_AVATAR_EXTS {
        if other_ext != ext {
            let _ = std::fs::remove_file(dir.join(format!("avatar.{other_ext}")));
        }
    }

    agent.updated_at = Utc::now();
    let _ = state.runtime.agents().save(&agent);
    let avatar_url = agent_avatar_url(&state, &id);
    Ok(Json(json!({
        "ok": true,
        "avatar_url": avatar_url,
        "agent": agent_summary_json(&state, &agent),
    })))
}

pub(super) async fn delete_agent_avatar(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    validate_id(&id)?;
    let mut agent = state.runtime.agents().get(&id)?;
    let dir = state.runtime.agents().paths().agent_dir(&id);
    for &(ext, _) in AGENT_AVATAR_EXTS {
        let _ = std::fs::remove_file(dir.join(format!("avatar.{ext}")));
    }
    agent.updated_at = Utc::now();
    let _ = state.runtime.agents().save(&agent);
    Ok(Json(json!({
        "ok": true,
        "avatar_url": Value::Null,
        "agent": agent_summary_json(&state, &agent),
    })))
}

pub(super) async fn retire_agent(
    State(state): State<AppState>,
    groups: Option<Extension<GroupManager>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let summary = state.runtime.retire_agent(&id, None).await?;
    if let Some(Extension(groups)) = groups {
        groups.spawn_account_mesh_all_reconcile(true);
    }
    Ok(Json(summary))
}

pub(super) async fn archive_agent(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let summary = state
        .runtime
        .set_agent_archived(&id, true, None)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(summary))
}

pub(super) async fn unarchive_agent(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let summary = state
        .runtime
        .set_agent_archived(&id, false, None)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(summary))
}

pub(super) async fn list_project_teams(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let summary = state
        .runtime
        .list_project_teams()
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(summary))
}

pub(super) async fn provision_project_team(
    State(state): State<AppState>,
    groups: Option<Extension<GroupManager>>,
    Json(spec): Json<astmora_core::runtime::ProvisionProjectTeamSpec>,
) -> Result<Json<Value>, ApiError> {
    let mut summary = state
        .runtime
        .provision_project_team(spec, None)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    if let Some(Extension(groups)) = groups {
        let slug = summary
            .get("project_slug")
            .and_then(Value::as_str)
            .unwrap_or("");
        let pname = summary
            .get("project_name")
            .and_then(Value::as_str)
            .unwrap_or(slug);
        let studio_pid = summary
            .get("studio_project_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let repo_dir = summary
            .get("repo_dir")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut members: Vec<String> = Vec::new();
        if let Some(team) = summary.get("team") {
            for k in ["lead", "qa", "ui", "pm"] {
                if let Some(id) = team.get(k).and_then(Value::as_str) {
                    if !id.is_empty() {
                        members.push(id.to_owned());
                    }
                }
            }
        }
        if !slug.is_empty() && !members.is_empty() {
            match groups
                .ensure_project_team_group(slug, pname, studio_pid, repo_dir, &members)
                .await
            {
                Ok(grp) => {
                    if let Some(obj) = summary.as_object_mut() {
                        obj.insert("group".to_owned(), json!(grp));
                    }
                }
                Err(err) => {
                    tracing::warn!(project_slug = %slug, %err, "failed to create project team group chat");
                }
            }
        }
        groups.spawn_account_mesh_all_reconcile(true);
    }
    Ok(Json(summary))
}

pub(super) async fn archive_project_team(
    State(state): State<AppState>,
    groups: Option<Extension<GroupManager>>,
    Path(slug): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let summary = state
        .runtime
        .set_project_team_archived(&slug, true, None)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    if let Some(Extension(groups)) = groups {
        let _ = groups
            .post_project_team_notice(
                &slug,
                "智能中枢",
                "📦 **项目组已归档休眠**\n成员已暂停自动响应与定时任务；群内沟通记录永久留档，后续启动二期迭代时随时可一键唤醒。",
                json!({
                    "event_type": "project_team.archived",
                    "project_slug": slug,
                }),
            )
            .await;
    }
    Ok(Json(summary))
}

pub(super) async fn unarchive_project_team(
    State(state): State<AppState>,
    groups: Option<Extension<GroupManager>>,
    Path(slug): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let summary = state
        .runtime
        .set_project_team_archived(&slug, false, None)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    if let Some(Extension(groups)) = groups {
        let _ = groups
            .post_project_team_notice(
                &slug,
                "智能中枢",
                "🌅 **项目组已唤醒**\n所有项目组角色已恢复在线协作状态，可以继续需求讨论、研发与验收。",
                json!({
                    "event_type": "project_team.unarchived",
                    "project_slug": slug,
                }),
            )
            .await;
    }
    Ok(Json(summary))
}

pub(super) async fn update_agent_trigger(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<UpdateTriggerBody>,
) -> Result<Json<Value>, ApiError> {
    let mut agent = state.runtime.agents().get(&id)?;
    agent.trigger = body.trigger;
    agent.updated_at = Utc::now();
    state.runtime.agents().save(&agent)?;
    Ok(Json(json!({
        "ok": true,
        "agent": agent_summary_json(&state, &agent),
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct PutAgentGuideBody {
    content: String,
}

pub(super) async fn get_agent_guide(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let agent = state.runtime.agents().get(&id)?;
    let path = astmora_core::runtime::agent_guide_path(&state.workspace_root, &id);
    let legacy = agent
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (source, exists, is_default, content) =
        if let Some(loaded) = astmora_core::runtime::load_agent_guide(
            &state.workspace_root,
            &id,
            legacy.is_none(),
        ) {
            let src = if loaded.is_default {
                "default_guide_md"
            } else {
                "guide_md"
            };
            (src, !loaded.is_default, loaded.is_default, loaded.content)
        } else if let Some(custom) = legacy {
            ("legacy_system_prompt", false, false, custom.to_owned())
        } else {
            (
                "template",
                false,
                false,
                astmora_core::runtime::generate_default_guide_template(&agent),
            )
        };
    Ok(Json(json!({
        "agent_id": id,
        "path": path.to_string_lossy(),
        "exists": exists,
        "is_default": is_default,
        "source": source,
        "content": content,
    })))
}

pub(super) async fn put_agent_guide(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<PutAgentGuideBody>,
) -> Result<Json<Value>, ApiError> {
    let _agent = state.runtime.agents().get(&id)?;
    let path = astmora_core::runtime::write_agent_guide(
        &state.workspace_root,
        &id,
        &body.content,
    )
    .map_err(|e| ApiError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: format!("failed to write GUIDE.md: {e}"),
    })?;
    Ok(Json(json!({
        "ok": true,
        "agent_id": id,
        "path": path.to_string_lossy(),
        "bytes": body.content.len(),
    })))
}
