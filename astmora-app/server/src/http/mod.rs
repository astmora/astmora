pub mod audio;
pub mod billing;
pub mod board;
pub mod browser;
pub mod bus;
pub mod channels;
pub mod config;
pub mod control;
pub mod credentials;
pub mod daemon;
pub mod device_locks;
pub mod devices;
pub mod files;
pub mod group_voice;
pub mod groups;
pub mod install;
pub mod live_control;
pub mod llm;
pub mod mcp_bridge;
pub mod mesh;
pub mod openilink;
pub mod password_manager;
pub mod plugins;
pub(crate) mod robot_voice_dsp;
pub mod runtime_overview;
pub mod security;
pub mod system_updates;
pub mod terminal;
pub mod triggers;
pub mod voice;
pub mod web_access;
pub mod wecom;
pub mod workbench_apps;
pub mod ws;
mod agents;
mod chat;
mod hub_meta;
mod memory_ops;
mod routes;
mod routes_ext;
mod schedules;
mod sessions;
mod system;
#[cfg(test)]
mod tests;

pub(crate) use agents::{agent_avatar_url, resolve_agent_device_name};
pub(crate) use chat::{
    classify_hub_front_desk_route, mirror_single_brain_exchange_to_tab,
    spawn_live_branch_squash_merge, HubChatRoute,
};

use std::path::PathBuf;

use axum::{
    http::StatusCode,
    response::IntoResponse,
    Extension, Json, Router,
};
use serde_json::{json, Value};

use crate::{
    browser::BrowserManager,
    bus::AttentionBus,
    channels::ChannelManager,
    config::ConfigStore,
    daemon::DaemonManager,
    devices::DeviceHub,
    domain::{DomainError, MAIN_SESSION_ID},
    groups::GroupManager,
    library::LibraryEngine,
    llm::{LlmError, LlmHub},
    mesh::{default_home_for_tests, MeshManager},
    plugins::PluginRegistry,
    runtime::Runtime,
    web_access::ServerWebAccess,
    wecom::WeComBridge,
};

use routes::{
    credentials_and_autonomy_routes, files_schedules_and_ops_routes, llm_and_agent_routes,
    system_and_browser_routes,
};
use routes_ext::{
    channels_devices_and_ota_routes, control_and_live_routes, group_chat_routes,
    mesh_and_compute_routes, plugin_and_sync_routes,
};

#[derive(Clone)]
pub struct AppState {
    pub llm: LlmHub,
    pub runtime: Runtime,
    pub workspace_root: PathBuf,
    pub bus: AttentionBus,
    pub devices: DeviceHub,
    pub shared_db: astmora_core::domain::SharedSqlite,
    pub config: ConfigStore,
}

impl axum::extract::FromRef<AppState> for DeviceHub {
    fn from_ref(state: &AppState) -> Self {
        state.devices.clone()
    }
}

/// View-only projection: overlays the live runtime state onto persisted session rows so a
/// page refresh mid-turn keeps `status: "running"`. Disk state is never modified.
pub(crate) fn annotate_session_values_with_live_status(
    runtime: &Runtime,
    agent_id: Option<&str>,
    sessions: Vec<Value>,
) -> Vec<Value> {
    sessions
        .into_iter()
        .map(|mut value| {
            let agent = agent_id
                .map(str::to_owned)
                .or_else(|| {
                    value
                        .get("agent_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_default();
            let session = value
                .get("id")
                .or_else(|| value.get("session_id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let closed = value.get("status").and_then(Value::as_str) == Some("closed");
            if !closed && !agent.is_empty() && !session.is_empty() {
                if runtime.is_session_active(&agent, &session) {
                    if let Some(map) = value.as_object_mut() {
                        map.insert("status".to_owned(), json!("running"));
                    }
                }
            }
            value
        })
        .collect()
}

pub(crate) fn annotate_sessions_with_live_status(
    runtime: &Runtime,
    agent_id: &str,
    sessions: &[astmora_core::domain::SessionSummary],
) -> Vec<Value> {
    let values: Vec<Value> = sessions
        .iter()
        .map(|s| serde_json::to_value(s).unwrap_or_else(|_| json!({})))
        .collect();
    annotate_session_values_with_live_status(runtime, Some(agent_id), values)
}

pub fn router(state: AppState) -> Router {
    let data_dir = state.runtime.agents().paths().data_dir().to_path_buf();
    let browser_mgr = BrowserManager::new(data_dir);
    browser_mgr.set_credentials(state.runtime.credentials().clone());
    browser_mgr.spawn_runtime_observer(&state.runtime);
    router_with_browser(state, browser_mgr)
}

pub fn router_with_browser(state: AppState, browser_mgr: BrowserManager) -> Router {
    let web_access = ServerWebAccess::new(state.config.clone(), &state.workspace_root);
    router_with_browser_and_web_access(state, browser_mgr, web_access)
}

pub fn router_with_browser_and_web_access(
    state: AppState,
    browser_mgr: BrowserManager,
    web_access: ServerWebAccess,
) -> Router {
    let daemon = DaemonManager::new(
        state.config.clone(),
        state.workspace_root.clone(),
        8000,
        "127.0.0.1:8000".to_owned(),
    );
    router_with_daemon_and_web_access(state, browser_mgr, web_access, daemon)
}

pub fn router_with_daemon_and_web_access(
    state: AppState,
    browser_mgr: BrowserManager,
    web_access: ServerWebAccess,
    daemon: DaemonManager,
) -> Router {
    router_with_all_extensions_and_daemon(state, browser_mgr, web_access, daemon)
}

pub fn router_with_extensions(state: AppState, browser_mgr: BrowserManager) -> Router {
    let web_access = ServerWebAccess::new(state.config.clone(), &state.workspace_root);
    let daemon = DaemonManager::new(
        state.config.clone(),
        state.workspace_root.clone(),
        8000,
        "127.0.0.1:8000".to_owned(),
    );
    router_with_all_extensions_and_daemon(state, browser_mgr, web_access, daemon)
}

pub fn router_with_all_extensions(state: AppState, browser_mgr: BrowserManager) -> Router {
    let web_access = ServerWebAccess::new(state.config.clone(), &state.workspace_root);
    let daemon = DaemonManager::new(
        state.config.clone(),
        state.workspace_root.clone(),
        8000,
        "127.0.0.1:8000".to_owned(),
    );
    router_with_all_extensions_and_daemon(state, browser_mgr, web_access, daemon)
}

pub fn router_with_all_extensions_and_web_access(
    state: AppState,
    browser_mgr: BrowserManager,
    web_access: ServerWebAccess,
) -> Router {
    let daemon = DaemonManager::new(
        state.config.clone(),
        state.workspace_root.clone(),
        8000,
        "127.0.0.1:8000".to_owned(),
    );
    router_with_all_extensions_and_daemon(state, browser_mgr, web_access, daemon)
}

pub fn router_with_all_extensions_and_daemon(
    state: AppState,
    browser_mgr: BrowserManager,
    web_access: ServerWebAccess,
    daemon: DaemonManager,
) -> Router {
    let home = default_home_for_tests(&state.workspace_root);
    let mesh = MeshManager::new(state.config.clone(), home);
    router_with_all_extensions_daemon_and_mesh(state, browser_mgr, web_access, daemon, mesh)
}

pub fn router_with_all_extensions_daemon_and_mesh(
    state: AppState,
    browser_mgr: BrowserManager,
    web_access: ServerWebAccess,
    daemon: DaemonManager,
    mesh: MeshManager,
) -> Router {
    let groups = GroupManager::new(state.config.clone(), mesh.clone(), state.bus.clone());
    router_with_all_extensions_daemon_mesh_and_groups(
        state,
        browser_mgr,
        web_access,
        daemon,
        mesh,
        groups,
    )
}

pub fn router_with_all_extensions_daemon_mesh_and_groups(
    state: AppState,
    browser_mgr: BrowserManager,
    web_access: ServerWebAccess,
    daemon: DaemonManager,
    mesh: MeshManager,
    groups: GroupManager,
) -> Router {
    let wecom = WeComBridge::new(
        state.runtime.clone(),
        state.config.clone(),
        state.runtime.credentials().clone(),
    );
    router_with_all_extensions_daemon_mesh_groups_and_wecom(
        state,
        browser_mgr,
        web_access,
        daemon,
        mesh,
        groups,
        wecom,
    )
}

pub fn router_with_all_extensions_daemon_mesh_groups_and_wecom(
    state: AppState,
    browser_mgr: BrowserManager,
    web_access: ServerWebAccess,
    daemon: DaemonManager,
    mesh: MeshManager,
    groups: GroupManager,
    wecom: WeComBridge,
) -> Router {
    let data_dir = state.runtime.agents().paths().data_dir().to_path_buf();
    let channels = ChannelManager::new(data_dir, state.runtime.clone(), state.bus.clone())
        .expect("initialize unified channel manager");
    router_with_all_extensions_daemon_mesh_groups_wecom_and_channels(
        state,
        browser_mgr,
        web_access,
        daemon,
        mesh,
        groups,
        wecom,
        channels,
    )
}

pub fn router_with_evolution_mode(
    state: AppState,
    mode: crate::autonomy::EvolutionMode,
) -> Router {
    let data_dir = state.runtime.agents().paths().data_dir().to_path_buf();
    let browser_mgr = BrowserManager::new(data_dir.clone());
    let web_access = ServerWebAccess::new(state.config.clone(), &state.workspace_root);
    let daemon = DaemonManager::new(
        state.config.clone(),
        state.workspace_root.clone(),
        8000,
        "127.0.0.1:8000".to_owned(),
    );
    let home = default_home_for_tests(&state.workspace_root);
    let mesh = MeshManager::new(state.config.clone(), home);
    let groups = GroupManager::new(state.config.clone(), mesh.clone(), state.bus.clone());
    let wecom = WeComBridge::new(
        state.runtime.clone(),
        state.config.clone(),
        state.runtime.credentials().clone(),
    );
    let channels = ChannelManager::new(data_dir, state.runtime.clone(), state.bus.clone())
        .expect("initialize unified channel manager");
    build_router_with_evolution_mode(
        state,
        browser_mgr,
        web_access,
        daemon,
        mesh,
        groups,
        wecom,
        channels,
        Some(mode),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn router_with_all_extensions_daemon_mesh_groups_wecom_and_channels(
    state: AppState,
    browser_mgr: BrowserManager,
    web_access: ServerWebAccess,
    daemon: DaemonManager,
    mesh: MeshManager,
    groups: GroupManager,
    wecom: WeComBridge,
    channels: ChannelManager,
) -> Router {
    build_router_with_evolution_mode(
        state,
        browser_mgr,
        web_access,
        daemon,
        mesh,
        groups,
        wecom,
        channels,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_router_with_evolution_mode(
    state: AppState,
    browser_mgr: BrowserManager,
    web_access: ServerWebAccess,
    daemon: DaemonManager,
    mesh: MeshManager,
    groups: GroupManager,
    wecom: WeComBridge,
    channels: ChannelManager,
    evolution_mode_override: Option<crate::autonomy::EvolutionMode>,
) -> Router {
    let replay_hub = ws::RunReplayHub::new(state.runtime.clone());
    state.runtime.set_capability_plugin_enabled(false);
    state.devices.attach_to_runtime_with_mesh_and_bus(
        &state.runtime,
        mesh.clone(),
        Some(state.bus.clone()),
    );
    mesh.attach_runtime(state.runtime.clone());
    let library_data_dir = state.runtime.memory().paths().data_dir().to_path_buf();
    let mut library_engine = LibraryEngine::open_with_llm(
        library_data_dir.clone(),
        state.workspace_root.clone(),
        state.runtime.memory().clone(),
        state.runtime.memory_embedder(),
        false,
        Some(state.llm.api().clone()),
    )
    .expect("initialize embedded astmora library engine");
    let session_sync = library_engine.attach_session_sync(
        state.runtime.agents().clone(),
        state.runtime.sessions().clone(),
        state.runtime.archive().clone(),
    );
    let mut endurance = library_engine.attach_endurance(
        Some(state.runtime.archive().clone()),
        state.llm.api().store().cloned(),
    );
    // Stale offline pure-web device GC rides the 6h endurance daemon (idempotent,
    // capped per cycle — never online/paired/control/mesh-bound devices).
    endurance.attach_devices(state.devices.clone());
    state.runtime.register_hook(session_sync.runtime_hook());
    state
        .runtime
        .register_hook(library_engine.experience_hook());
    state
        .runtime
        .register_tool_provider(library_engine.experience_tool_provider());
    groups
        .attach_local_db(state.shared_db.clone())
        .expect("initialize local group store");
    groups.attach_runtime(state.runtime.clone());
    let group_voice =
        crate::group_voice::GroupVoiceManager::new(groups.clone(), mesh.clone(), state.bus.clone());
    if let Ok(rt_handle) = tokio::runtime::Handle::try_current() {
        let gv_boot = group_voice.clone();
        rt_handle.spawn(async move {
            gv_boot.start().await;
        });
    }
    state.runtime.register_hook(groups.runtime_hook());
    state.runtime.register_tool_provider(groups.tool_provider());
    let boot_endurance = endurance.clone();
    tokio::spawn(async move {
        // Yield briefly so the HTTP listener binds and serves the initial desktop/web UI burst
        // without contending on SQLite locks or disk I/O during cold startup.
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let _ = boot_endurance.reconcile_on_startup().await;
    });
    endurance.spawn_markdown_watcher();
    endurance.spawn_periodic_daemon();
    if std::env::var("ASTMORA_AUTO_SESSION_SYNC")
        .ok()
        .is_some_and(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))
    {
        let boot_session_sync = session_sync.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let report = boot_session_sync.sync_all_sessions(false).await;
            tracing::info!(
                synced = report.synced,
                unchanged = report.unchanged,
                skipped = report.skipped,
                errors = report.errors.len(),
                "startup agent-session markdown sync to knowledge base completed"
            );
        });
    }
    let library_state = library_engine.state().clone();
    let autonomy_kernel = crate::autonomy::AutonomyKernel::open(
        state.shared_db.clone(),
        state.runtime.clone(),
        library_state.experiences.clone(),
        state.bus.clone(),
        state.workspace_root.clone(),
    )
    .expect("initialize autonomy v3 kernel");
    {
        let groups_for_project_notice = groups.clone();
        autonomy_kernel.attach_project_group_notifier(std::sync::Arc::new(
            move |slug, sender, body, payload| {
                let g = groups_for_project_notice.clone();
                tokio::spawn(async move {
                    if let Err(err) = g
                        .post_project_team_notice(&slug, &sender, &body, payload)
                        .await
                    {
                        tracing::warn!(
                            project_slug = %slug,
                            error = %err,
                            "failed to post Studio delivery notice to project group chat"
                        );
                    }
                });
            },
        ));
    }
    state
        .runtime
        .register_tool_provider(std::sync::Arc::new(
            crate::autonomy::AutonomyToolProvider::new(autonomy_kernel.clone()),
        ));
    state
        .runtime
        .register_hook(std::sync::Arc::new(crate::autonomy::AutonomyRuntimeHook));
    let apps_engine = crate::apps::AppsEngine::open(library_data_dir.clone())
        .expect("initialize apps launchpad store");
    let app_store_manager =
        crate::apps::AppStoreManager::new(state.config.clone(), state.runtime.clone());
    let file_workbench = crate::files_ext::FileWorkbench::open(
        library_data_dir,
        state.workspace_root.clone(),
        library_state.vault_root.clone(),
        state.config.clone(),
    )
    .expect("initialize file workbench store");
    state
        .runtime
        .set_knowledge_provider(Some(library_engine.knowledge_provider()));
    let plugin_registry = PluginRegistry::new(
        state.runtime.credentials().clone(),
        state.config.clone(),
        state.runtime.clone(),
        wecom.clone(),
    );
    state
        .runtime
        .register_tool_provider(plugin_registry.tool_provider());
    let plugin_data_store = crate::plugins::PluginDataStore::new(state.shared_db.clone())
        .expect("initialize plugin_kv store");
    let hub_control = crate::hub_control::HubControlService::new(
        state.shared_db.clone(),
        state.runtime.clone(),
        state.bus.clone(),
        state.config.clone(),
        plugin_registry.clone(),
        state.workspace_root.clone(),
        state.devices.clone(),
    )
    .expect("initialize intelligence-hub control service");
    if let Some(mode) = evolution_mode_override {
        hub_control.set_evolution_mode(mode);
    }
    hub_control.attach_groups(groups.clone());
    hub_control.attach_autonomy_kernel(autonomy_kernel.clone());
    let task_center = crate::tasks::TaskCenterService::open(
        state.shared_db.clone(),
        state.runtime.clone(),
        state.bus.clone(),
    )
    .expect("initialize unified task center");
    task_center.attach_directive_dispatcher(hub_control.queued_directive_dispatcher());
    task_center.attach_autonomy(autonomy_kernel.clone());
    hub_control.attach_task_center(task_center.clone());
    state.runtime.register_tool_provider(task_center.tool_provider());
    state.runtime.register_hook(task_center.runtime_hook());
    // Start the autonomy pump only AFTER policy flags, directive dispatcher, router quota
    // probe, and task center have all been wired.
    autonomy_kernel.spawn_pump();
    hub_control.spawn_background_hooks();
    let trigger_engine = crate::triggers::TriggerEngine::open(
        state.shared_db.clone(),
        state.runtime.clone(),
        autonomy_kernel.clone(),
        state.bus.clone(),
        plugin_registry.clone(),
        state.workspace_root.clone(),
    )
    .expect("initialize unified trigger engine");
    trigger_engine.spawn_scheduler();
    let sync_data_dir = state.runtime.agents().paths().data_dir().to_path_buf();
    let sync_service = crate::sync::SyncService::open(
        state.shared_db.clone(),
        plugin_registry.clone(),
        library_state.vault_root.clone(),
        sync_data_dir,
        state.workspace_root.clone(),
    )
    .expect("initialize unified Sync Protocol v1 service");
    plugin_registry
        .sync_coordinator()
        .attach_fs_sync(sync_service.fs.clone());
    let mesh_agents = crate::mesh_agents::MeshAgentCoordinator::new(
        mesh.clone(),
        state.config.clone(),
        state.runtime.clone(),
        hub_control.clone(),
    );
    state
        .runtime
        .register_tool_provider(mesh_agents.tool_provider());
    let entitlement = crate::entitlement::EntitlementManager::new(mesh.clone(), state.config.clone())
        .with_llm(state.llm.api().clone());
    // Warm entitlement & official AI gateway auto-injection asynchronously on startup
    // and react immediately whenever Hub pushes `HubBellEvent::EntitlementChanged`.
    entitlement.spawn_background_sync();
    let app_gateway = crate::plugins::AppGatewayManager::new(
        state.config.clone(),
        plugin_registry.clone(),
        mesh.clone(),
    );
    app_gateway.spawn_reconciler();
    Router::new()
        .merge(system_and_browser_routes())
        .merge(mesh_and_compute_routes())
        .merge(group_chat_routes())
        .merge(credentials_and_autonomy_routes())
        .merge(plugin_and_sync_routes())
        .merge(control_and_live_routes())
        .merge(channels_devices_and_ota_routes())
        .merge(llm_and_agent_routes())
        .merge(files_schedules_and_ops_routes())
        .with_state(state.clone())
        // Unified Task & Work-Order Center (/api/tasks/*)
        .nest("/api/tasks", task_center.router())
        // Native Embedded Astmora Library (Knowledge Base + Visual Memory Vault + Media Vault)
        .nest("/api/library", library_engine.router())
        // Sun-Panel / KodCloud-inspired Apps Launchpad + Independent Workbench Apps & App Store (/api/apps/*)
        .nest(
            "/api/apps",
            apps_engine
                .router()
                .merge(workbench_apps::workbench_apps_router(state.clone())),
        )
        .layer(axum::middleware::from_fn(daemon::remote_auth_middleware))
        .layer(axum::middleware::from_fn(daemon::request_id_middleware))
        .layer(Extension(browser_mgr))
        .layer(Extension(state.bus.clone()))
        .layer(Extension(replay_hub))
        .layer(Extension(plugin_registry))
        .layer(Extension(app_gateway))
        .layer(Extension(app_store_manager))
        .layer(Extension(plugin_data_store))
        .layer(Extension(sync_service))
        .layer(Extension(web_access))
        .layer(Extension(daemon))
        .layer(Extension(mesh))
        .layer(Extension(mesh_agents))
        .layer(Extension(groups))
        .layer(Extension(group_voice))
        .layer(Extension(wecom))
        .layer(Extension(channels))
        .layer(Extension(file_workbench))
        .layer(Extension(library_state))
        .layer(Extension(hub_control))
        .layer(Extension(task_center))
        .layer(Extension(autonomy_kernel))
        .layer(Extension(trigger_engine))
        .layer(Extension(entitlement))
        .layer(crate::entitlement::build_server_cors_layer())
}


/// Normalize incoming session IDs so empty values or legacy `user:<agent_id>` aliases
/// consistently map to `astmora-next`'s canonical `main` session.
pub(super) fn normalize_session_id(raw: Option<&str>, agent_id: &str) -> String {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty() || trimmed == MAIN_SESSION_ID || trimmed == format!("user:{agent_id}") {
        MAIN_SESSION_ID.to_owned()
    } else {
        trimmed.to_owned()
    }
}


pub(super) fn default_limit() -> usize {
    50
}

pub(super) fn default_search_limit() -> usize {
    20
}


pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

impl From<LlmError> for ApiError {
    fn from(err: LlmError) -> Self {
        let status = match &err {
            LlmError::InvalidConfig(_) => StatusCode::BAD_REQUEST,
            LlmError::ModelNotFound(_) => StatusCode::NOT_FOUND,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, err.to_string())
    }
}

impl From<DomainError> for ApiError {
    fn from(err: DomainError) -> Self {
        let status = match &err {
            DomainError::InvalidId(_)
            | DomainError::InvalidInput(_)
            | DomainError::ProtectedMainSession => StatusCode::BAD_REQUEST,
            DomainError::AgentNotFound(_)
            | DomainError::SessionNotFound { .. }
            | DomainError::ScheduleNotFound(_)
            | DomainError::CredentialNotFound(_) => StatusCode::NOT_FOUND,
            DomainError::AgentAlreadyExists(_) | DomainError::ProtectedHub(_) => {
                StatusCode::CONFLICT
            }
            DomainError::Io(_) | DomainError::Json(_) | DomainError::Storage(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        Self::new(status, err.to_string())
    }
}
