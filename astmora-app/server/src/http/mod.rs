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

use std::{collections::BTreeMap, convert::Infallible, path::PathBuf};

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{any, delete, get, patch, post, put},
    Extension, Json, Router,
};
use chrono::Utc;
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::{wrappers::UnboundedReceiverStream, StreamExt};

use crate::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::{
        connect_mcp_server, list_mcp_servers, remove_mcp_server, McpServerSpec, McpTransport,
    },
    channels::ChannelManager,
    config::ConfigStore,
    daemon::DaemonManager,
    devices::DeviceHub,
    domain::{
        infer_agent_category, parse_run_at, validate_id, AgentConfig, CreateScheduleRequest,
        DomainError, HubTaskKind, HubTaskStatus, ScheduleDelay, ScheduleTarget, SessionEngine,
        TriggerMode, MAIN_SESSION_ID,
    },
    groups::GroupManager,
    library::LibraryEngine,
    llm::{ImageAttachment, LlmError, LlmHub},
    memory::{MemoryKind, MemoryScope, MemoryTier, MemoryWriteOptions},
    mesh::{default_home_for_tests, MeshManager},
    plugins::PluginRegistry,
    runtime::{Runtime, RuntimeEvent, TurnRequest},
    web_access::ServerWebAccess,
    wecom::WeComBridge,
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

fn system_and_browser_routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/metrics", get(prometheus_metrics))
        // Friendly root pointer on the API port: browsers landing on the API listener
        // get a JSON hint instead of a bare 404 (Web UI lives on the Web Access listener).
        .route("/", get(api_root_hint))
        // Agent-isolated Chromium CDP Built-in Workbench Browser + Local/LAN Preview Serving
        .route("/api/browser/profiles", get(browser::list_browser_profiles))
        .route("/api/browser/state", get(browser::get_browser_state))
        .route("/api/browser/open", post(browser::open_browser_url))
        .route(
            "/api/browser/tabs/{id}/activate",
            post(browser::activate_browser_tab),
        )
        .route("/api/browser/tabs/{id}", delete(browser::close_browser_tab))
        .route("/api/browser/navigate", post(browser::navigate_browser))
        .route("/api/browser/resize", post(browser::resize_browser))
        .route(
            "/api/browser/inspect",
            post(browser::inspect_browser_element),
        )
        .route("/api/browser/logs", get(browser::get_browser_logs))
        .route("/api/browser/control", post(browser::set_browser_control))
        .route("/api/browser/backend", post(browser::set_browser_backend))
        .route("/api/browser/policy", post(browser::set_browser_policy))
        .route("/api/browser/context", post(browser::capture_browser_context))
        .route(
            "/api/browser/leases",
            get(browser::list_browser_leases).post(browser::grant_browser_lease),
        )
        .route("/api/browser/leases/{id}", delete(browser::revoke_browser_lease))
        .route(
            "/api/browser/approvals/{id}",
            post(browser::resolve_browser_approval),
        )
        .route("/api/browser/stream", get(browser::browser_stream_ws))
        .route(
            "/api/browser/native-bridge",
            get(browser::browser_native_bridge_ws),
        )
        // Built-in Zero-Leak Password Manager for Managed Chromium CDP
        .route(
            "/api/browser/passwords/matches",
            get(password_manager::get_browser_password_matches),
        )
        .route(
            "/api/browser/passwords/detect-form",
            post(password_manager::detect_browser_login_form),
        )
        .route(
            "/api/browser/passwords/fill",
            post(password_manager::fill_browser_password),
        )
        .route(
            "/api/browser/passwords/save-current",
            post(password_manager::save_browser_current_password),
        )
        .route(
            "/api/browser/passwords/fill-generated",
            post(password_manager::fill_generated_browser_password),
        )
        .route("/api/preview/fs/{*path}", get(browser::serve_preview_fs))
        .route(
            "/api/preview/proxy/{port}",
            any(browser::proxy_localhost_root),
        )
        .route(
            "/api/preview/proxy/{port}/",
            any(browser::proxy_localhost_root),
        )
        .route(
            "/api/preview/proxy/{port}/{*rest}",
            any(browser::proxy_localhost_path),
        )
        .route("/api/runtime/status", get(runtime_status))
        .route(
            "/api/runtime/overview",
            get(runtime_overview::get_runtime_overview),
        )
        .route(
            "/api/runtime/session-traces",
            get(runtime_overview::get_session_traces),
        )
        .route("/api/runtime/drain", post(set_runtime_drain))
        // Security Policy, OS Sandbox Status & Interactive Tool Approvals
        .route(
            "/api/security/policy",
            get(security::get_security_policy).put(security::update_security_policy),
        )
        .route(
            "/api/security/policy/reload",
            post(security::reload_security_policy),
        )
        // Unified Config Center (SQLite persisted + startup/runtime env injection)
        .route(
            "/api/config",
            get(config::list_config)
                .put(config::upsert_config_item)
                .post(config::upsert_config_item),
        )
        .route("/api/config/batch", post(config::batch_upsert_config))
        .route("/api/config/export", get(config::export_config))
        .route("/api/config/{key}", delete(config::delete_config_item))
        // Opt-in Web Access gate (disabled by default; controlled only from loopback CLI/TUI/Desktop)
        .route(
            "/api/web-access",
            get(web_access::get_web_access)
                .put(web_access::update_web_access)
                .post(web_access::update_web_access),
        )
        .route(
            "/api/web-access/sessions",
            get(web_access::list_web_access_sessions)
                .delete(web_access::revoke_all_web_access_sessions),
        )
        .route(
            "/api/web-access/sessions/{id}",
            delete(web_access::revoke_web_access_session),
        )
        // Daemon Identity, Multi-Route Manifest, QR Pairing & Remote Auth
        .route("/api/daemon/info", get(daemon::get_daemon_info))
        .route(
            "/api/daemon/auth",
            put(daemon::update_daemon_auth).post(daemon::update_daemon_auth),
        )
        .route("/api/pair/create", post(daemon::create_pairing_ticket))
        .route("/api/pair/exchange", post(daemon::exchange_pairing_code))
        .route("/api/pair/devices", get(daemon::list_paired_devices))
        .route(
            "/api/pair/devices/{id}",
            delete(daemon::revoke_paired_device),
        )
        // Account Auth Gate & Astmora Hub Identity (Email OTP / Register / Password / Google & GitHub OAuth)
        .route("/api/auth/status", get(mesh::get_auth_status))
        .route("/api/auth/providers", get(mesh::get_auth_providers))
        // Dual-Edition Billing & Entitlements (Personal SaaS Free-All / Subscription Switch)
        .route("/api/billing/status", get(billing::get_billing_status))
        .route("/api/billing/checkout", post(billing::post_billing_checkout))
}

fn mesh_and_compute_routes() -> Router<AppState> {
    Router::new()
        // Astmora Mesh (TUN-less QUIC P2P + Hub Directory & Relay)
        .route("/api/mesh/status", get(mesh::get_mesh_status))
        .route("/api/mesh/hub/connect", post(mesh::hub_connect))
        .route("/api/mesh/hub/register", post(mesh::hub_register))
        .route("/api/mesh/hub/login", post(mesh::hub_login))
        .route("/api/mesh/hub/email/send-code", post(mesh::hub_send_email_code))
        .route("/api/mesh/hub/email/login", post(mesh::hub_email_login))
        .route("/api/mesh/hub/oauth/start", post(mesh::hub_oauth_start))
        .route("/api/mesh/hub/oauth/poll", post(mesh::hub_oauth_poll))
        .route("/api/mesh/hub/logout", post(mesh::hub_logout))
        .route("/api/mesh/hub/unbind", post(mesh::hub_unbind))
        .route("/api/mesh/self/name", patch(mesh::rename_mesh_self))
        .route("/api/mesh/nodes", get(mesh::list_mesh_nodes))
        .route("/api/mesh/nodes/compact-ips", post(mesh::compact_mesh_ips))
        .route("/api/mesh/nodes/{node_id}/name", patch(mesh::rename_mesh_node))
        .route("/api/mesh/nodes/{node_id}/ip", patch(mesh::set_mesh_node_ip))
        .route("/api/mesh/nodes/{node_id}/domain", patch(mesh::set_mesh_node_domain))
        // Multi-Group Device Mesh Management
        .route(
            "/api/mesh/groups",
            get(mesh::list_mesh_groups).post(mesh::create_mesh_group),
        )
        .route("/api/mesh/groups/join", post(mesh::join_mesh_group))
        .route(
            "/api/mesh/groups/{group_id}",
            get(mesh::get_mesh_group)
                .patch(mesh::update_mesh_group)
                .delete(mesh::delete_mesh_group),
        )
        .route(
            "/api/mesh/groups/{group_id}/invites",
            post(mesh::create_mesh_group_invite),
        )
        .route(
            "/api/mesh/groups/{group_id}/invites/{invite_id}",
            delete(mesh::revoke_mesh_group_invite),
        )
        .route(
            "/api/mesh/groups/{group_id}/members/{node_id}",
            patch(mesh::update_mesh_group_member).delete(mesh::remove_mesh_group_member),
        )
        .route("/api/mesh/ping/{node_id}", post(mesh::ping_mesh_node))
        .route("/api/mesh/pair/create", post(mesh::create_mesh_pair_invite))
        .route("/api/mesh/pair/redeem", post(mesh::redeem_mesh_pair_invite))
        .route("/api/mesh/grants", get(mesh::list_mesh_grants))
        .route(
            "/api/mesh/grants/{grant_id}",
            delete(mesh::revoke_mesh_grant),
        )
        .route("/api/mesh/tunnels/open", post(mesh::open_mesh_tunnel))
        .route(
            "/api/mesh/tunnels/{node_id}",
            delete(mesh::close_mesh_tunnel),
        )
        // Optional L3 Virtual NIC (TUN) control
        .route(
            "/api/mesh/tun",
            get(mesh::get_mesh_tun_status).post(mesh::update_mesh_tun),
        )
        // Mesh Network Management (Exit Node, Subnet Router & Jump Port Forwards)
        .route("/api/mesh/network/status", get(mesh::get_mesh_network_status))
        .route("/api/mesh/network/exit", post(mesh::update_mesh_exit_network))
        .route("/api/mesh/network/jump", post(mesh::create_mesh_jump_rule))
        .route(
            "/api/mesh/network/jump/{id}",
            patch(mesh::update_mesh_jump_rule).delete(mesh::delete_mesh_jump_rule),
        )
        .route(
            "/api/mesh/network/probe",
            post(mesh::probe_mesh_network_target),
        )
        // Wildcard Public Domain Ingress Route Management (Loopback Admin -> Hub)
        .route(
            "/api/mesh/domains",
            get(mesh::list_mesh_domain_routes).post(mesh::create_mesh_domain_route),
        )
        .route(
            "/api/mesh/domains/{id}",
            patch(mesh::update_mesh_domain_route).delete(mesh::delete_mesh_domain_route),
        )
        // Authenticated Mesh-Peer-Only Remote Execution RPCs (Hands + Remote ACP)
        .route("/api/mesh/rpc/info", get(mesh::rpc_info))
        .route("/api/mesh/rpc/tool", post(mesh::rpc_exec_tool))
        .route("/api/mesh/rpc/acp/agents", get(mesh::rpc_list_acp_agents))
        .route(
            "/api/mesh/rpc/acp/agents/{id}/probe",
            post(mesh::rpc_probe_acp_agent),
        )
        .route("/api/mesh/rpc/acp/close", post(mesh::rpc_close_acp_window))
        .route("/api/mesh/rpc/acp/turn/ws", get(mesh::rpc_acp_turn_ws))
        // Same-Account Mesh Agent Discovery, Direct Chat Proxy, and Agent-to-Agent Collaboration
        .route(
            "/api/mesh/rpc/agents",
            get(crate::mesh_agents::rpc_list_agents),
        )
        .route(
            "/api/mesh/rpc/agents/{agent_id}/ask",
            post(crate::mesh_agents::rpc_ask_agent),
        )
        .route(
            "/api/mesh/rpc/agents/{agent_id}/delegate",
            post(crate::mesh_agents::rpc_delegate_agent),
        )
        .route(
            "/api/mesh/rpc/agents/{agent_id}/delegate/{directive_id}",
            get(crate::mesh_agents::rpc_delegate_status),
        )
        .route(
            "/api/mesh/rpc/agents/{agent_id}/delegate/{directive_id}/stop",
            post(crate::mesh_agents::rpc_delegate_stop),
        )
        .route(
            "/api/mesh/rpc/groups/{id}/key",
            get(groups::rpc_wrap_account_mesh_group_key),
        )
        .route("/api/mesh/agents", get(crate::mesh_agents::list_mesh_agents))
        .route(
            "/api/mesh/agents/self/{agent_id}",
            patch(crate::mesh_agents::update_self_agent_mesh_share),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/sessions",
            get(crate::mesh_agents::proxy_remote_agent_sessions)
                .post(crate::mesh_agents::proxy_remote_agent_sessions),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/sessions/{session_id}/context",
            get(crate::mesh_agents::proxy_remote_agent_session_context),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/sessions/{session_id}/stream",
            get(crate::mesh_agents::proxy_remote_agent_session_stream),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/history",
            get(crate::mesh_agents::proxy_remote_agent_history),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/chat",
            post(crate::mesh_agents::proxy_remote_agent_chat_sse),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/steer",
            post(crate::mesh_agents::proxy_remote_agent_steer),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/stop",
            post(crate::mesh_agents::proxy_remote_agent_stop),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/avatar",
            get(crate::mesh_agents::proxy_remote_agent_avatar),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/ask",
            post(crate::mesh_agents::local_ask_remote_agent),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/delegate",
            post(crate::mesh_agents::local_delegate_remote_agent),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/delegate/{directive_id}",
            get(crate::mesh_agents::local_delegate_remote_status),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/delegate/{directive_id}/stop",
            post(crate::mesh_agents::local_delegate_remote_stop),
        )
        .route(
            "/api/mesh/rpc/compute-share/catalog",
            get(crate::compute_share::rpc_catalog),
        )
        .route(
            "/api/mesh/rpc/compute-share/claim",
            post(crate::compute_share::rpc_claim),
        )
        .route(
            "/api/mesh/rpc/compute-share/forward/{provider_id}/{*rest}",
            post(crate::compute_share::rpc_forward),
        )
        .route(
            "/api/compute-share",
            get(crate::compute_share::get_share)
                .put(crate::compute_share::put_share)
                .delete(crate::compute_share::delete_share),
        )
        .route(
            "/api/compute-share/records",
            post(crate::compute_share::create_record),
        )
        .route(
            "/api/compute-share/records/{id}",
            patch(crate::compute_share::update_record)
                .delete(crate::compute_share::delete_record),
        )
        .route(
            "/api/compute-share/records/{id}/rotate-key",
            post(crate::compute_share::rotate_record_key),
        )
        .route(
            "/api/compute-share/key",
            post(crate::compute_share::create_key),
        )
        .route(
            "/api/compute-share/proxy/{node_id}/{provider_id}/{*rest}",
            post(crate::compute_share::proxy_forward),
        )
}

fn group_chat_routes() -> Router<AppState> {
    Router::new()
        // End-to-End Encrypted Group Chat & Collaboration Groups (local + same-owner/paired multi-device)
        .route(
            "/api/groups",
            get(groups::list_groups).post(groups::create_group),
        )
        .route("/api/groups/join-invite", post(groups::join_invite))
        .route(
            "/api/groups/voice/active",
            get(group_voice::list_active_rooms),
        )
        .route(
            "/api/groups/{id}/voice/room",
            get(group_voice::get_group_voice_room),
        )
        .route(
            "/api/groups/{id}/voice/start",
            post(group_voice::start_group_voice),
        )
        .route(
            "/api/groups/{id}/voice/invite",
            post(group_voice::invite_group_voice),
        )
        .route(
            "/api/groups/{id}/voice/decline",
            post(group_voice::decline_group_voice),
        )
        .route(
            "/api/groups/{id}/voice/leave",
            post(group_voice::leave_group_voice),
        )
        .route(
            "/api/groups/{id}/voice/ws",
            get(group_voice::group_voice_ws_handler),
        )
        .route(
            "/api/groups/{id}",
            get(groups::get_group)
                .patch(groups::update_group)
                .delete(groups::delete_group),
        )
        .route("/api/groups/{id}/leave", post(groups::leave_group))
        .route("/api/groups/{id}/settings", get(groups::get_settings))
        .route("/api/groups/{id}/cache/clear", post(groups::clear_cache))
        .route("/api/groups/{id}/invite", get(groups::get_invite))
        .route("/api/groups/{id}/key", put(groups::set_group_key))
        .route("/api/groups/{id}/read", post(groups::mark_read))
        .route("/api/groups/{id}/members", get(groups::list_members))
        .route(
            "/api/groups/{id}/members/{node_id}",
            patch(groups::update_member).delete(groups::remove_member),
        )
        .route(
            "/api/groups/{id}/agents",
            get(groups::list_agents).post(groups::add_agent),
        )
        .route(
            "/api/groups/{id}/agents/{node_id}/{agent_id}",
            patch(groups::update_agent).delete(groups::remove_agent),
        )
        .route(
            "/api/groups/{id}/agent-settings",
            get(groups::list_group_agent_settings),
        )
        .route(
            "/api/groups/{id}/agents/{agent_id}/settings",
            get(groups::get_agent_settings).put(groups::put_agent_settings),
        )
        .route("/api/groups/{id}/search", get(groups::search_messages))
        .route(
            "/api/groups/{id}/agents/{agent_id}/stop",
            post(groups::stop_agent),
        )
        .route(
            "/api/groups/{id}/join-requests",
            get(groups::list_join_requests).post(groups::request_join),
        )
        .route(
            "/api/groups/{id}/join-requests/{request_id}/review",
            post(groups::review_join_request),
        )
        .route(
            "/api/groups/{id}/events",
            get(groups::list_events).post(groups::post_event),
        )
        .route(
            "/api/groups/{id}/events/{seq}/retry",
            post(groups::retry_event),
        )
        .route("/api/groups/{id}/sync", post(groups::sync_group))
        .route("/api/groups/{id}/summaries", post(groups::post_summary))
        .route(
            "/api/groups/{id}/tasks",
            get(groups::list_tasks).post(groups::create_task),
        )
        .route(
            "/api/groups/{id}/tasks/{task_id}/claim",
            post(groups::claim_task),
        )
        .route(
            "/api/groups/{id}/tasks/{task_id}/submit",
            post(groups::submit_task),
        )
        .route(
            "/api/groups/{id}/tasks/{task_id}/review",
            post(groups::review_task),
        )
        .route(
            "/api/groups/{id}/policy",
            get(groups::get_policy).put(groups::put_policy),
        )
        .route(
            "/api/groups/{id}/files",
            get(groups::list_files)
                .post(groups::upload_file)
                .layer(DefaultBodyLimit::max(104 * 1024 * 1024)),
        )
        .route(
            "/api/groups/{id}/files/{file_id}",
            delete(groups::delete_file),
        )
        .route(
            "/api/groups/{id}/files/{file_id}/content",
            get(groups::get_file_content),
        )
        .route(
            "/api/groups/{id}/files/{file_id}/preview",
            get(groups::get_file_preview),
        )
}

fn credentials_and_autonomy_routes() -> Router<AppState> {
    Router::new()
        // Encrypted External-System Credential Vault, Interactive Fill Prompts & Audit Logs
        .route(
            "/api/credentials",
            get(credentials::list_credentials).post(credentials::create_credential),
        )
        .route(
            "/api/credentials/audit",
            get(credentials::list_all_audit_logs),
        )
        .route(
            "/api/credentials/requests",
            get(credentials::list_credential_requests),
        )
        .route(
            "/api/credentials/requests/{id}/submit",
            post(credentials::submit_credential_request),
        )
        .route(
            "/api/credentials/requests/{id}/cancel",
            post(credentials::cancel_credential_request),
        )
        .route(
            "/api/credentials/{id}",
            get(credentials::get_credential)
                .put(credentials::update_credential)
                .delete(credentials::delete_credential),
        )
        .route(
            "/api/credentials/{id}/reveal",
            post(credentials::reveal_credential),
        )
        .route(
            "/api/credentials/{id}/test",
            post(credentials::test_credential),
        )
        .route(
            "/api/credentials/{id}/audit",
            get(credentials::list_credential_audit_logs),
        )
        .route(
            "/api/credentials/{id}/totp",
            get(password_manager::get_credential_totp),
        )
        .route(
            "/api/credentials/import-csv",
            post(password_manager::import_credentials_csv),
        )
        .route("/api/security/approvals", get(security::list_approvals))
        .route(
            "/api/security/approvals/{id}/resolve",
            post(security::resolve_approval),
        )
        .route("/api/security/reviews", get(security::list_reviews))
        .route("/api/security/reviews/{id}", get(security::get_review))
        // Workbench L0-L3 Attention Bus & Interactive Choice Cards (`ask_choice`)
        .route("/api/choices", get(bus::list_choices))
        .route("/api/choices/{id}/answer", post(bus::answer_choice))
        .route("/api/choices/{id}/cancel", post(bus::cancel_choice))
        .route("/api/service-notices", get(bus::list_service_notices))
        .route(
            "/api/service-notices/read",
            post(bus::mark_service_notices_read),
        )
        .route(
            "/api/service-notices/clear",
            post(bus::clear_service_notices),
        )
        .route(
            "/api/service-notices/{id}",
            delete(bus::delete_service_notice),
        )
        // Intelligence Hub balanced gatekeeper policy & decision ledger
        .route(
            "/api/hub/gatekeeper",
            get(crate::hub_control::http::get_gatekeeper)
                .put(crate::hub_control::http::update_gatekeeper),
        )
        .route(
            "/api/hub/autonomy",
            get(crate::hub_control::http::get_hub_autonomy)
                .put(crate::hub_control::http::update_hub_autonomy),
        )
        .route(
            "/api/hub/autonomy/pulse",
            post(crate::hub_control::http::pulse_hub_autonomy),
        )
        .route(
            "/api/hub/decisions",
            get(crate::hub_control::http::list_decisions),
        )
        .route(
            "/api/hub/brains",
            get(crate::hub_control::http::get_hub_brains),
        )
        .route(
            "/api/hub/brains/{id}/stop",
            post(crate::hub_control::http::stop_hub_brain),
        )
        .route(
            "/api/hub/directives",
            get(crate::hub_control::http::list_directives)
                .post(crate::hub_control::http::create_directive),
        )
        .route(
            "/api/hub/directives/{id}/cancel",
            post(crate::hub_control::http::cancel_directive),
        )
        .route(
            "/api/hub/inbox",
            get(crate::hub_control::http::list_main_inbox),
        )
        .route(
            "/api/hub/feedback",
            get(crate::hub_control::http::list_feedback)
                .post(crate::hub_control::http::submit_feedback),
        )
        .route(
            "/api/hub/feedback-group/poll",
            post(crate::hub_control::http::poll_feedback_group),
        )
        // Unified Plugin Control Plane & Marketplace (APP/1.0)
        .route("/api/plugins", get(plugins::list_plugins))
        .route("/api/plugins/events", get(plugins::stream_plugin_events))
        .route("/api/plugins/skill", post(plugins::upsert_skill_plugin))
        .route(
            "/api/plugins/local-modules/sync",
            post(plugins::sync_local_native_module),
        )
        .route(
            "/api/plugins/local-modules/{id}",
            get(plugins::get_local_native_module),
        )
        .route(
            "/api/plugins/sync/catalog",
            get(plugins::get_plugin_sync_catalog),
        )
        .route(
            "/api/plugins/sync/kv",
            post(plugins::sync_plugin_kv).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/api/plugins/sync/credentials",
            post(plugins::sync_plugin_credentials).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/api/plugins/sync/files/{id}",
            post(plugins::sync_plugin_data_files).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/api/plugins/sync/peer",
            post(plugins::configure_plugin_peer_sync),
        )
        .route(
            "/api/plugins/sync/status",
            get(plugins::get_plugin_peer_sync_status),
        )
        .route(
            "/api/plugins/external",
            post(plugins::register_external_plugin),
        )
        .route(
            "/api/plugins/external/{id}/refresh",
            post(plugins::refresh_external_plugin),
        )
        .route(
            "/api/plugins/external/{id}/events",
            post(crate::autonomy::http::ingest_external_plugin_event),
        )
        .route(
            "/api/plugins/external/{id}",
            delete(plugins::remove_external_plugin),
        )
        // Astmora Autonomy v3: Unified 3-Lane Job Queues, Homeostasis Sensor, Hub Evolution & Fitness
        .route(
            "/api/autonomy/overview",
            get(crate::autonomy::http::get_autonomy_overview),
        )
        .route(
            "/api/autonomy/fitness",
            get(crate::autonomy::http::get_autonomy_fitness),
        )
        .route(
            "/api/autonomy/genes",
            get(crate::autonomy::http::list_autonomy_genes),
        )
        .route(
            "/api/autonomy/genes/{id}/rollback",
            post(crate::autonomy::http::rollback_autonomy_gene),
        )
        .route(
            "/api/autonomy/evolution/runs",
            get(crate::autonomy::http::list_evolution_runs),
        )
        .route(
            "/api/autonomy/evolution/run",
            post(crate::autonomy::http::trigger_evolution_run),
        )
        .route(
            "/api/autonomy/evolution/opportunities",
            get(crate::autonomy::http::get_evolution_opportunities),
        )
        .route(
            "/api/autonomy/evolution/trace",
            get(crate::autonomy::http::get_evolution_trace),
        )
        .route(
            "/api/autonomy/evolution/apply-gene",
            post(crate::autonomy::http::apply_evolution_gene),
        )
        .route(
            "/api/autonomy/evolution/patrol",
            post(crate::autonomy::http::trigger_backbrain_patrol),
        )
        .route(
            "/api/autonomy/proposals",
            get(crate::autonomy::http::list_evolution_proposals)
                .post(crate::autonomy::http::submit_evolution_proposal),
        )
        .route(
            "/api/autonomy/proposals/{id}/approve",
            post(crate::autonomy::http::approve_evolution_proposal),
        )
        .route(
            "/api/autonomy/proposals/{id}/dismiss",
            post(crate::autonomy::http::dismiss_evolution_proposal),
        )
        .route(
            "/api/autonomy/proposals/{id}/verify",
            post(crate::autonomy::http::verify_evolution_proposal),
        )
        .route(
            "/api/autonomy/companion/reach-out",
            post(crate::autonomy::http::trigger_companion_reach_out),
        )
        .route(
            "/api/autonomy/companion/weather",
            get(crate::autonomy::http::get_companion_weather),
        )
        .route(
            "/api/queues",
            get(crate::autonomy::http::list_queues).post(crate::autonomy::http::enqueue_queue_job),
        )
        .route(
            "/api/queues/stats",
            get(crate::autonomy::http::get_queue_stats),
        )
        .route(
            "/api/queues/{id}",
            get(crate::autonomy::http::get_queue_job),
        )
        .route(
            "/api/queues/{id}/promote",
            post(crate::autonomy::http::promote_queue_job),
        )
        .route(
            "/api/queues/{id}/requeue",
            post(crate::autonomy::http::requeue_queue_job),
        )
        .route(
            "/api/queues/{id}/cancel",
            post(crate::autonomy::http::cancel_queue_job),
        )
}

fn plugin_and_sync_routes() -> Router<AppState> {
    Router::new()
        .route("/api/plugins/market", get(plugins::list_market))
        .route("/api/plugins/market/sync", post(plugins::sync_market))
        .route(
            "/api/plugins/market/sources",
            post(plugins::add_market_source),
        )
        .route(
            "/api/plugins/market/sources/{id}",
            delete(plugins::remove_market_source),
        )
        .route(
            "/api/plugins/market/install/plugin",
            post(plugins::install_market_plugin),
        )
        .route(
            "/api/plugins/market/install/blueprint",
            post(plugins::install_market_blueprint),
        )
        .route(
            "/api/plugins/market/uninstall/plugin",
            post(plugins::uninstall_market_plugin),
        )
        .route(
            "/api/plugins/market/publish",
            post(plugins::publish_market_plugin),
        )
        .route("/api/plugins/runtimes", get(plugins::list_plugin_runtimes))
        .route(
            "/api/plugins/runtimes/{name}/ensure",
            post(plugins::ensure_plugin_runtime),
        )
        .route(
            "/api/plugins/{id}",
            get(plugins::get_plugin).delete(plugins::remove_plugin),
        )
        .route("/api/plugins/{id}/status", get(plugins::get_plugin_status))
        .route(
            "/api/plugins/{id}/config",
            put(plugins::update_plugin_config).post(plugins::update_plugin_config),
        )
        .route("/api/plugins/{id}/rpc", post(plugins::call_plugin_rpc))
        .route(
            "/api/plugins/{id}/net/fetch",
            post(plugins::proxy_plugin_net_fetch),
        )
        .route(
            "/api/plugins/{id}/credentials",
            get(plugins::list_plugin_credentials).post(plugins::upsert_plugin_credential),
        )
        .route(
            "/api/plugins/{id}/credentials/{cred_id}",
            delete(plugins::delete_plugin_credential),
        )
        .route(
            "/api/plugins/{id}/runtime/credentials/{cred_id}/resolve",
            post(plugins::resolve_plugin_runtime_credential),
        )
        .route(
            "/api/plugins/{id}/mesh/nodes",
            get(plugins::list_plugin_mesh_nodes),
        )
        .route(
            "/api/plugins/{id}/runtime/mesh/forward",
            post(plugins::open_plugin_runtime_mesh_forward),
        )
        .route(
            "/api/plugins/{id}/runtime/mesh/capture-sink",
            get(plugins::get_plugin_runtime_mesh_capture_sink)
                .post(plugins::set_plugin_runtime_mesh_capture_sink),
        )
        .route(
            "/api/plugins/{id}/runtime/status",
            get(plugins::get_plugin_runtime_status),
        )
        .route(
            "/api/plugins/{id}/runtime/restart",
            post(plugins::restart_plugin_runtime),
        )
        .route(
            "/api/plugins/{id}/runtime-location",
            get(plugins::get_plugin_runtime_location).put(plugins::put_plugin_runtime_location),
        )
        .route(
            "/api/plugins/external-skills/inspect",
            post(plugins::inspect_direct_external_skills),
        )
        .route(
            "/api/plugins/external-skills/install",
            post(plugins::install_direct_external_skills),
        )
        .route(
            "/api/plugins/external-skills/uninstall",
            post(plugins::uninstall_direct_external_skills),
        )
        .route(
            "/api/plugins/{id}/external-skills",
            get(plugins::get_plugin_external_skills),
        )
        .route(
            "/api/plugins/{id}/external-skills/install",
            post(plugins::install_plugin_external_skills),
        )
        .route(
            "/api/plugins/{id}/external-skills/uninstall",
            post(plugins::uninstall_plugin_external_skills),
        )
        .route("/api/plugins/publish", get(plugins::get_app_gateway_status))
        .route("/api/plugins/hub-market", get(plugins::list_hub_market_apps))
        .route(
            "/api/plugins/{id}/publish",
            get(plugins::get_plugin_publish)
                .put(plugins::put_plugin_publish)
                .delete(plugins::delete_plugin_publish),
        )
        .route(
            "/api/plugins/{id}/publish/market",
            post(plugins::submit_plugin_hub_market).delete(plugins::withdraw_plugin_hub_market),
        )
        .route(
            "/api/plugins/{id}/publish/package",
            post(plugins::upload_plugin_hub_package),
        )
        .route(
            "/api/plugins/{id}/publish/package/{pkg_id}",
            delete(plugins::withdraw_plugin_hub_package),
        )
        // Unified Astmora Sync Protocol v1 (State Sync + FS Sync + Resumable Large-File Xfer)
        .route(
            "/api/sync/v1/state/exchange",
            post(crate::sync::http::state_exchange),
        )
        .route(
            "/api/sync/v1/state/{namespace}",
            get(crate::sync::http::state_list_namespace),
        )
        .route(
            "/api/sync/v1/events",
            get(crate::sync::http::stream_sync_events),
        )
        .route(
            "/api/sync/v1/fs/{scope}/diff",
            post(crate::sync::http::fs_diff),
        )
        .route(
            "/api/sync/v1/fs/{scope}/batch-pull",
            post(crate::sync::http::fs_batch_pull),
        )
        .route(
            "/api/sync/v1/fs/{scope}/batch-push",
            post(crate::sync::http::fs_batch_push).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route(
            "/api/sync/v1/fs/{scope}/ack",
            post(crate::sync::http::fs_ack),
        )
        .route(
            "/api/sync/v1/fs/xfer/{ticket_id}",
            get(crate::sync::http::fs_xfer_download)
                .put(crate::sync::http::fs_xfer_upload)
                .layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/api/plugins/{id}/module", get(plugins::get_plugin_ui_module))
        .route("/api/plugins/{id}/pack", get(plugins::get_plugin_pack))
        .route("/api/plugins/{id}/ui", get(plugins::get_plugin_ui_bundle))
        .route(
            "/api/plugins/{id}/ui/{*asset_path}",
            get(plugins::get_plugin_ui_asset),
        )
        .route(
            "/api/plugins/{id}/app",
            any(plugins::proxy_plugin_app_root).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/api/plugins/{id}/app/",
            any(plugins::proxy_plugin_app_root).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/api/plugins/{id}/app/{*rest}",
            any(plugins::proxy_plugin_app).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route("/api/plugins/{id}/data", get(plugins::list_plugin_data))
        .route(
            "/api/plugins/{id}/data/{*key}",
            get(plugins::get_plugin_data)
                .put(plugins::put_plugin_data)
                .delete(plugins::delete_plugin_data),
        )
}

fn control_and_live_routes() -> Router<AppState> {
    Router::new()
        // Native Astmora Control (cross-device hardware H.264 streaming & remote input over /astmora/control/1)
        .route("/api/control/devices", get(control::list_devices))
        .route(
            "/api/control/devices/{id}/invoke",
            post(control::invoke_device),
        )
        .route(
            "/api/control/devices/{id}/rdp-tunnel",
            post(control::open_rdp_tunnel),
        )
        .route(
            "/api/control/devices/{id}/screen/stream",
            get(control::screen_stream_ws),
        )
        .route(
            "/api/control/mobile-uplink/{stream_id}",
            get(control::mobile_uplink_ws),
        )
        .route(
            "/api/control/trusted-peers",
            get(control::list_trusted_peers),
        )
        .route(
            "/api/control/trusted-peers/{node_id}",
            delete(control::revoke_trusted_peer),
        )
        // Standalone Invite-Code Remote Control (Dual Invites + Zero Mesh Discovery)
        .route(
            "/api/control/invites",
            get(control::get_control_invites).patch(control::update_control_invite),
        )
        .route(
            "/api/control/invites/refresh",
            post(control::refresh_control_invite),
        )
        .route("/api/control/events", get(control::control_events_sse))
        .route(
            "/api/control/connect-code",
            post(control::connect_control_by_code),
        )
        .route("/api/control/sessions", get(control::list_control_sessions))
        .route(
            "/api/control/sessions/{session_id}",
            delete(control::close_control_session),
        )
        .route(
            "/api/control/sessions/{session_id}/invoke",
            post(control::invoke_control_session),
        )
        .route(
            "/api/control/sessions/{session_id}/screen/stream",
            get(control::control_session_stream_ws),
        )
        // Astmora Live real-time control, 4-mode arbiter, overlay drawings, Confirm Pill & Six-Clocks
        .route("/api/live-control/state", get(live_control::get_state))
        .route("/api/live-control/mode", post(live_control::set_mode))
        .route(
            "/api/live-control/command",
            post(live_control::execute_command),
        )
        .route("/api/live-control/draw", post(live_control::draw_overlay))
        .route(
            "/api/live-control/confirm/{confirm_id}",
            post(live_control::resolve_confirm),
        )
        .route(
            "/api/live-control/emergency-stop",
            post(live_control::emergency_stop),
        )
        .route("/api/live-control/metrics", get(live_control::get_metrics))
        .route("/api/live-control/ws", get(live_control::live_ws))
        .route(
            "/api/live-control/proactive-trigger",
            post(live_control::trigger_proactive_dialogue),
        )
        .route("/api/live-control/plan", post(live_control::plan_live))
        .route(
            "/api/live-control/realtime/ws",
            get(live_control::realtime_ws),
        )
        .route(
            "/api/live-control/private-mode",
            get(live_control::get_private_mode).post(live_control::set_private_mode),
        )
        .route(
            "/api/live-control/app-notes",
            get(live_control::list_app_notes).post(live_control::add_app_note),
        )
        .route(
            "/api/live-control/app-notes/{app}",
            delete(live_control::delete_app_notes),
        )
        .route("/api/live-control/macros", get(live_control::list_macros))
        .route(
            "/api/live-control/macros/distill",
            post(live_control::distill_macro),
        )
        .route(
            "/api/live-control/macros/run-heal",
            post(live_control::run_macro_heal),
        )
        .route("/api/live-control/bench", post(live_control::run_benchmark))
        .route(
            "/api/live-control/motor/status",
            get(live_control::get_motor_status),
        )
        .route(
            "/api/live-control/motor/step",
            post(live_control::step_motor),
        )
        .route(
            "/api/live-control/motor/run",
            post(live_control::run_motor),
        )
        .route(
            "/api/live-control/motor/stop",
            post(live_control::stop_motor),
        )
        .route(
            "/api/live-control/text-screen/status",
            get(live_control::get_text_screen_status),
        )
        .route(
            "/api/live-control/text-screen/start",
            post(live_control::start_text_screen),
        )
        .route(
            "/api/live-control/text-screen/stop",
            post(live_control::stop_text_screen),
        )
        .route(
            "/api/live-control/text-screen/scan",
            post(live_control::scan_text_screen_now),
        )
        .route(
            "/api/live-control/text-screen/history",
            get(live_control::get_text_screen_history),
        )
        .route(
            "/api/live-control/text-screen/stream",
            get(live_control::stream_text_screen),
        )
}

fn channels_devices_and_ota_routes() -> Router<AppState> {
    Router::new()
        // WeChat OpeniLink configurable binding table (open_id <-> agent_id <-> device)
        .route(
            "/api/openilink/bindings",
            get(openilink::list_bindings).post(openilink::upsert_binding),
        )
        .route(
            "/api/openilink/bindings/{open_id}",
            get(openilink::get_binding).delete(openilink::delete_binding),
        )
        // WeCom (企业微信) AI Bot multi-bot long-connection channel, file I/O & routing table
        .route("/api/wecom/status", get(wecom::get_status))
        .route(
            "/api/wecom/config",
            put(wecom::update_config).post(wecom::update_config),
        )
        .route("/api/wecom/reconnect", post(wecom::reconnect))
        .route("/api/wecom/send", post(wecom::send_message))
        .route("/api/wecom/send-file", post(wecom::send_file))
        .route("/api/wecom/bots", get(wecom::list_bots).post(wecom::create_bot))
        .route(
            "/api/wecom/bots/{id}",
            get(wecom::get_bot)
                .put(wecom::update_bot)
                .post(wecom::update_bot)
                .delete(wecom::delete_bot),
        )
        .route("/api/wecom/bots/{id}/reconnect", post(wecom::reconnect_bot))
        .route("/api/wecom/bots/{id}/send", post(wecom::send_message_for_bot))
        .route(
            "/api/wecom/bots/{id}/send-file",
            post(wecom::send_file_for_bot),
        )
        .route(
            "/api/wecom/bots/{id}/bindings",
            get(wecom::list_bot_bindings).post(wecom::upsert_bot_binding),
        )
        .route(
            "/api/wecom/bots/{id}/bindings/{chat_key}",
            delete(wecom::delete_bot_binding),
        )
        .route(
            "/api/wecom/bindings",
            get(wecom::list_bindings).post(wecom::upsert_binding),
        )
        .route(
            "/api/wecom/bindings/{chat_key}",
            get(wecom::get_binding).delete(wecom::delete_binding),
        )
        // Unified multi-channel gateway (WeChat OpeniLink, WeCom callback, Feishu, Telegram, Webhook)
        .route(
            "/api/channels",
            get(channels::list_channels).post(channels::create_channel),
        )
        .route(
            "/api/channels/bindings",
            get(channels::list_bindings).post(channels::upsert_binding),
        )
        .route(
            "/api/channels/bindings/{id}",
            delete(channels::delete_binding),
        )
        .route(
            "/api/channels/wecom/{id}/webhook",
            get(channels::wecom_webhook_get).post(channels::wecom_webhook_post),
        )
        .route(
            "/api/channels/feishu/{id}/webhook",
            post(channels::feishu_webhook_post),
        )
        .route(
            "/api/channels/webhook/{id}/inbound",
            post(channels::generic_webhook_inbound),
        )
        .route(
            "/api/channels/{id}",
            get(channels::get_channel)
                .put(channels::update_channel)
                .delete(channels::delete_channel),
        )
        .route("/api/channels/{id}/toggle", post(channels::toggle_channel))
        .route(
            "/api/channels/{id}/restart",
            post(channels::restart_channel),
        )
        .route("/api/channels/{id}/test", post(channels::test_channel))
        .route(
            "/api/channels/{id}/wechat/qr",
            get(channels::get_wechat_qr).post(channels::start_wechat_qr),
        )
        .route(
            "/api/channels/{id}/wechat/logout",
            post(channels::logout_wechat),
        )
        // Unified Device & Work Client Registry (native /ws clients + Mesh nodes)
        .route("/api/devices", get(devices::list_devices))
        .route(
            "/api/devices/{id}/lock",
            get(device_locks::get_device_lock)
                .post(device_locks::acquire_device_lock)
                .delete(device_locks::release_device_lock),
        )
        .route("/api/devices/{id}/status", get(devices::get_device_status))
        .route(
            "/api/devices/{id}",
            post(devices::rename_device).delete(devices::forget_device),
        )
        .route("/api/clients", get(list_clients))
        .route("/api/clients/{id}", delete(devices::forget_client))
        .route("/api/clients/{id}/work", put(devices::set_work_client))
        .route("/api/work-client", delete(devices::clear_work_client))
        .route("/api/clients/{id}/files", get(files::list_client_files))
        .route(
            "/api/clients/{id}/files/preview",
            get(files::preview_client_file),
        )
        .route(
            "/api/clients/{id}/files/text",
            post(files::save_client_text_file),
        )
        .route(
            "/api/clients/{id}/files/download",
            get(files::download_client_file),
        )
        .route(
            "/api/clients/{id}/files/content",
            get(files::download_client_file),
        )
        .route(
            "/api/clients/{id}/files/upload",
            post(files::upload_client_file),
        )
        .route(
            "/api/clients/{id}/files/trash",
            post(files::trash_client_file),
        )
        .route(
            "/api/clients/{id}/files/mkdir",
            post(files::mkdir_client_file),
        )
        .route(
            "/api/clients/{id}/files/create",
            post(files::create_client_file),
        )
        .route(
            "/api/clients/{id}/files/rename",
            post(files::rename_client_file),
        )
        .route(
            "/api/clients/{id}/files/copy",
            post(files::copy_client_file),
        )
        // CLI & Android OTA distribution
        .route("/install.sh", get(install::install_sh))
        .route("/install.ps1", get(install::install_ps1))
        .route("/install/astmora", get(install::cli_linux_download))
        .route("/install/astmora.sha256", get(install::cli_linux_sha256))
        .route("/install/astmora.exe", get(install::cli_windows_download))
        .route(
            "/install/astmora.exe.sha256",
            get(install::cli_windows_sha256),
        )
        .route(
            "/install/astmora.apk.json",
            get(install::android_update_manifest),
        )
        .route("/install/astmora.apk", get(install::android_apk_download))
}

fn llm_and_agent_routes() -> Router<AppState> {
    Router::new()
        // LLM API & ACP routes (mounted from http::llm)
        .route("/api/llm/catalog", get(llm::catalog))
        .route(
            "/api/llm/providers",
            get(llm::list_providers).post(llm::upsert_provider),
        )
        .route("/api/llm/providers/{id}", delete(llm::delete_provider))
        .route(
            "/api/llm/providers/{id}/enabled",
            patch(llm::set_provider_enabled),
        )
        .route(
            "/api/llm/providers/{id}/oauth/logout",
            post(llm::logout_provider_oauth),
        )
        .route(
            "/api/llm/providers/oauth/openai/start",
            post(llm::start_openai_oauth),
        )
        .route(
            "/api/llm/providers/oauth/openai/status/{flow_id}",
            get(llm::openai_oauth_status),
        )
        .route(
            "/api/llm/providers/oauth/openai/complete",
            post(llm::complete_openai_oauth),
        )
        .route(
            "/api/llm/providers/oauth/openai/cancel/{flow_id}",
            post(llm::cancel_openai_oauth),
        )
        .route("/api/llm/providers/scan", post(llm::scan_providers))
        .route("/api/llm/providers/probe", post(llm::probe_provider))
        .route("/api/llm/providers/test", post(llm::test_provider))
        .route(
            "/api/llm/models",
            get(llm::list_models).post(llm::upsert_model),
        )
        .route("/api/llm/models/{id}", delete(llm::delete_model))
        // Task #81: model capability groups (same-group-first failover management)
        .route(
            "/api/llm/model-groups",
            get(llm::list_model_groups).post(llm::upsert_model_group),
        )
        .route(
            "/api/llm/model-groups/{id}",
            delete(llm::delete_model_group),
        )
        .route("/api/llm/complete", post(llm::complete))
        .route("/api/llm/acp/agents", get(llm::list_acp_agents))
        .route(
            "/api/llm/acp/agents/{id}/probe",
            get(llm::probe_acp_agent).post(llm::probe_acp_agent),
        )
        .route("/api/llm/acp/agents/{id}/turn", post(llm::acp_turn))
        .route("/api/mcp/{agent_id}", post(mcp_bridge::handle_mcp_bridge))
        .route("/api/llm/calls", get(llm::list_calls))
        // Local / Remote OpenAI-compatible Audio ASR & TTS proxy + Hub Voice Conversation WS
        .route("/api/audio/status", get(audio::status))
        .route("/api/audio/stream", get(audio::stream))
        .route("/api/audio/speech", post(audio::speech))
        .route("/api/audio/voices", get(audio::voices))
        .route(
            "/api/robot/profile",
            get(audio::get_robot_profile).post(audio::set_robot_profile),
        )
        .route("/api/audio/voiceprint", get(audio::voiceprint_status))
        .route(
            "/api/audio/voiceprint/settings",
            put(audio::voiceprint_update_settings),
        )
        .route(
            "/api/audio/voiceprint/enroll",
            post(audio::voiceprint_enroll)
                .layer(DefaultBodyLimit::max(audio::MAX_AUDIO_UPLOAD_BYTES)),
        )
        .route(
            "/api/audio/voiceprint/verify",
            post(audio::voiceprint_verify)
                .layer(DefaultBodyLimit::max(audio::MAX_AUDIO_UPLOAD_BYTES)),
        )
        .route(
            "/api/audio/voiceprint/{profile_id}",
            delete(audio::voiceprint_delete),
        )
        .route(
            "/api/audio/transcriptions",
            post(audio::transcribe)
                .layer(DefaultBodyLimit::max(audio::MAX_AUDIO_UPLOAD_BYTES)),
        )
        .route("/api/voice/session", get(voice::session))
        .route("/api/voice/calls", post(voice::initiate_call))
        .route("/api/voice/calls/active", get(voice::list_active_calls))
        .route("/api/voice/calls/{call_id}/respond", post(voice::respond_call))
        // Live runtime event bus SSE & WebSocket bridge (web, desktop, Android, CLI)
        .route("/api/events", get(stream_events_sse))
        .route("/ws", get(ws::ws_handler))
        // Interactive Workbench PTY Terminal (WebSocket + REST session management)
        .route("/api/terminal/sessions", get(terminal::list_sessions))
        .route(
            "/api/terminal/sessions/{term_id}",
            delete(terminal::delete_terminal_session),
        )
        .route("/api/terminal/ws", get(terminal::terminal_ws))
        // Agent & Session routes (hot files)
        .route("/api/agent", get(list_agents).post(create_agent))
        .route("/api/agent/models", get(list_agent_models))
        .route("/api/agent/{id}", get(get_agent).delete(retire_agent))
        .route("/api/agent/{id}/archive", post(archive_agent))
        .route("/api/agent/{id}/unarchive", post(unarchive_agent))
        .route("/api/projects/teams", get(list_project_teams))
        .route("/api/projects/provision-team", post(provision_project_team))
        .route("/api/projects/{slug}/archive", post(archive_project_team))
        .route(
            "/api/projects/{slug}/unarchive",
            post(unarchive_project_team),
        )
        .route(
            "/api/agent/{id}/avatar",
            get(get_agent_avatar)
                .post(upload_agent_avatar)
                .delete(delete_agent_avatar)
                .layer(DefaultBodyLimit::max(6 * 1024 * 1024)),
        )
        .route("/api/agent/{id}/model", post(update_agent_model))
        .route(
            "/api/agent/{id}/reasoning-effort",
            post(update_agent_reasoning_effort),
        )
        .route(
            "/api/agent/{id}/empowerment",
            post(update_agent_empowerment),
        )
        .route("/api/agent/{id}/trigger", put(update_agent_trigger))
        .route(
            "/api/agent/{id}/guide",
            get(get_agent_guide).put(put_agent_guide),
        )
        .route("/api/agent/{id}/schedules", get(list_agent_schedules))
        .route("/api/agent/{id}/chat", post(agent_chat_sse))
        .route("/api/agent/{id}/steer", post(steer_agent))
        .route("/api/agent/{id}/stop", post(stop_agent))
        .route("/api/agent/{id}/forks", get(list_agent_forks))
        .route(
            "/api/agent/{id}/sessions",
            get(list_sessions).post(create_session),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}",
            get(get_session).delete(close_session),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/engine",
            put(update_session_engine),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/retire",
            post(retire_session),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/target",
            put(update_session_target),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/context",
            get(get_session_context),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/trace",
            get(get_session_trace),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/stream",
            get(agent_session_stream_resume),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/export-replay",
            post(export_session_replay),
        )
        // Git Worktrees & Turn File Checkpoints (`/rewind`)
        .route("/api/worktrees", get(list_worktrees))
        .route("/api/worktrees/{id}/diff", get(get_worktree_diff))
        .route("/api/worktrees/{id}/merge", post(merge_worktree))
        .route("/api/worktrees/{id}/discard", post(discard_worktree))
        .route("/api/agent/{id}/checkpoints", get(list_agent_checkpoints))
        .route(
            "/api/agent/{id}/checkpoints/{checkpoint_id}/diff",
            get(get_agent_checkpoint_diff),
        )
        .route("/api/agent/{id}/rewind", post(rewind_agent_checkpoint))
        .route("/api/agent/{id}/rewind/undo", post(undo_agent_rewind))
}

fn files_schedules_and_ops_routes() -> Router<AppState> {
    Router::new()
        // Sandboxed workspace file browser/editor/upload/trash/crud routes for the workbench UI
        .route("/api/files", get(files::list_files))
        .route("/api/files/preview", get(files::preview_file))
        .route("/api/files/text", post(files::save_text_file))
        .route(
            "/api/files/upload",
            post(files::upload_file).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route("/api/files/upload/init", post(files::init_chunked_upload))
        .route(
            "/api/files/upload/chunk",
            put(files::put_upload_chunk).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/api/files/upload/complete",
            post(files::complete_chunked_upload),
        )
        .route(
            "/api/files/upload/{upload_id}",
            delete(files::abort_chunked_upload),
        )
        .route("/api/files/fetch-url", post(files::fetch_url_to_workspace))
        .route("/api/files/download", get(files::download_file))
        .route("/api/files/content", get(files::download_file))
        .route(
            "/api/files/trash",
            get(files::list_trash).post(files::trash_file),
        )
        .route("/api/files/trash/restore", post(files::restore_trash))
        .route("/api/files/trash/delete", post(files::delete_trash_item))
        .route("/api/files/trash/empty", post(files::empty_trash))
        .route("/api/files/mkdir", post(files::mkdir_file))
        .route("/api/files/create", post(files::create_file))
        .route("/api/files/rename", post(files::rename_file))
        .route("/api/files/copy", post(files::copy_file))
        .route("/api/files/batch", post(files::batch_file_ops))
        .route("/api/files/search", get(files::search_files))
        .route("/api/files/virtual", get(files::list_virtual_view))
        .route(
            "/api/files/meta",
            get(files::get_file_meta).put(files::update_file_meta),
        )
        .route(
            "/api/files/lock",
            post(files::acquire_file_lock).delete(files::release_file_lock),
        )
        .route("/api/files/versions", get(files::list_file_versions))
        .route(
            "/api/files/versions/snapshot",
            post(files::snapshot_file_version),
        )
        .route("/api/files/versions/read", get(files::read_file_version))
        .route(
            "/api/files/versions/restore",
            post(files::restore_file_version),
        )
        .route("/api/files/hex", get(files::hex_preview_file))
        .route("/api/files/archive/list", get(files::list_archive_file))
        .route(
            "/api/files/archive/read",
            get(files::read_archive_entry_file),
        )
        .route(
            "/api/files/archive/extract",
            post(files::extract_archive_file),
        )
        .route("/api/files/office/preview", get(files::office_preview_file))
        .route(
            "/api/files/shares",
            get(crate::files_ext::shares::list_shares).post(crate::files_ext::shares::create_share),
        )
        .route(
            "/api/files/shares/{token}",
            delete(crate::files_ext::shares::revoke_share),
        )
        .route(
            "/api/files/webdav/config",
            get(crate::files_ext::webdav::get_webdav_config)
                .put(crate::files_ext::webdav::update_webdav_config),
        )
        // Public controllable share links & upload dropboxes
        .route(
            "/s/{token}",
            get(crate::files_ext::shares::public_share_page),
        )
        .route(
            "/api/public/shares/{token}/meta",
            get(crate::files_ext::shares::public_share_meta),
        )
        .route(
            "/api/public/shares/{token}/verify",
            post(crate::files_ext::shares::public_share_verify),
        )
        .route(
            "/api/public/shares/{token}/list",
            get(crate::files_ext::shares::public_share_list),
        )
        .route(
            "/api/public/shares/{token}/preview",
            get(crate::files_ext::shares::public_share_preview),
        )
        .route(
            "/api/public/shares/{token}/download",
            get(crate::files_ext::shares::public_share_download),
        )
        .route(
            "/api/public/shares/{token}/upload",
            post(crate::files_ext::shares::public_share_upload)
                .layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        // Optional RFC-4918 WebDAV mount endpoint
        .route(
            "/dav",
            any(crate::files_ext::webdav::handle_webdav)
                .layer(DefaultBodyLimit::max(256 * 1024 * 1024)),
        )
        .route(
            "/dav/",
            any(crate::files_ext::webdav::handle_webdav)
                .layer(DefaultBodyLimit::max(256 * 1024 * 1024)),
        )
        .route(
            "/dav/{*path}",
            any(crate::files_ext::webdav::handle_webdav)
                .layer(DefaultBodyLimit::max(256 * 1024 * 1024)),
        )
        // Host-managed autonomous wake-up schedules (SQLite persisted)
        .route("/api/schedules", get(list_schedules).post(create_schedule))
        .route("/api/schedules/{id}", delete(cancel_schedule))
        // Unified Trigger Center (Schedule & External Triggers -> Agent / SystemMethod / Script)
        .route(
            "/api/triggers",
            get(triggers::list_triggers).post(triggers::create_trigger),
        )
        .route("/api/triggers/runs", get(triggers::list_all_trigger_runs))
        .route("/api/triggers/methods", get(triggers::list_trigger_methods))
        .route("/api/triggers/preview-cron", post(triggers::preview_cron))
        .route(
            "/api/triggers/system/{id}/fire",
            post(triggers::fire_system_builtin),
        )
        .route(
            "/api/triggers/hook/{id_or_slug}",
            post(triggers::external_trigger_hook),
        )
        .route(
            "/api/triggers/{id}",
            get(triggers::get_trigger)
                .put(triggers::update_trigger)
                .delete(triggers::delete_trigger),
        )
        .route("/api/triggers/{id}/toggle", post(triggers::toggle_trigger))
        .route("/api/triggers/{id}/fire", post(triggers::fire_trigger))
        .route(
            "/api/triggers/{id}/rotate-secret",
            post(triggers::rotate_trigger_secret),
        )
        .route("/api/triggers/{id}/runs", get(triggers::list_trigger_runs))
        // Hub System Core Management: sessions, tasks, patrol, capabilities
        .route("/api/hub/sessions", get(hub_list_sessions))
        .route("/api/hub/tasks", get(hub_list_tasks).post(hub_create_task))
        .route("/api/hub/tasks/{task_id}", get(hub_get_task))
        .route("/api/hub/patrol", post(hub_patrol))
        .route("/api/hub/direct-links", get(hub_list_direct_links))
        // Window Attention + Schedule Timeline Board (DAG routes retired in favor of /api/tasks)
        .route("/api/board", get(board::get_board))
        // Local Capabilities (Blueprints & MCP)
        .route(
            "/api/capabilities/blueprints",
            get(list_capability_blueprints),
        )
        .route(
            "/api/capabilities/blueprints/{id}",
            get(get_capability_blueprint),
        )
        .route(
            "/api/capabilities/mcp",
            get(list_capability_mcp).post(upsert_capability_mcp),
        )
        .route(
            "/api/capabilities/mcp/{id}",
            patch(patch_capability_mcp).delete(delete_capability_mcp),
        )
        .route(
            "/api/capabilities/mcp/{id}/probe",
            get(probe_capability_mcp).post(probe_capability_mcp),
        )
        // Cold SQLite history & memory recall routes
        .route("/api/agent/{id}/history", get(list_agent_history))
        .route("/api/history/search", get(search_history))
        .route("/api/memories", post(create_or_supersede_memory))
        .route("/api/memories/{id}", delete(forget_core_memory))
        .route("/api/memories/recall", get(recall_memories))
        .route("/api/memories/hot", get(get_hot_memory).put(put_hot_memory))
        .route("/api/memories/stats", get(memory_stats))
        .route("/api/memories/maintenance", post(run_memory_maintenance))
        .route("/api/memories/distill", post(distill_memory_now))
        .route("/api/memories/consolidate", post(consolidate_memory_now))
        // Autonomous Self-Update against astmora-releases
        .route(
            "/api/system/updates/check",
            get(system_updates::check_system_updates),
        )
        .route(
            "/api/system/updates/channel",
            get(system_updates::get_system_update_channel)
                .post(system_updates::set_system_update_channel),
        )
        .route(
            "/api/system/updates/apply",
            post(system_updates::apply_system_update),
        )
        .route(
            "/api/system/updates/rollback",
            post(system_updates::rollback_system_update),
        )
        .route("/api/system/trace-diagnose", get(get_trace_diagnose))
        .route("/api/system/capabilities", get(config::system_capabilities))
}

#[derive(Debug, Deserialize)]
struct ChatBody {
    message: String,
    #[serde(default, alias = "session")]
    session_id: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
    #[serde(default)]
    attachment_paths: Vec<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    interrupt: bool,
    #[serde(default)]
    steer: bool,
    #[serde(default)]
    origin_device_id: Option<String>,
    #[serde(default)]
    origin_device_name: Option<String>,
    #[serde(default)]
    origin_platform: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CreateSessionBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    from_session_id: Option<String>,
    #[serde(default)]
    through_seq: Option<i64>,
    #[serde(default)]
    worktree: bool,
}

#[derive(Debug, Default, Deserialize)]
struct WorktreesQuery {
    #[serde(default)]
    agent_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WorktreeMergeBody {
    #[serde(default)]
    squash: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct WorktreeDiscardBody {
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Default, Deserialize)]
struct SessionScopedQuery {
    #[serde(default, alias = "session")]
    session_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RewindBody {
    #[serde(default, alias = "session")]
    session_id: Option<String>,
    #[serde(default)]
    checkpoint_id: Option<String>,
    #[serde(default, alias = "rewind_chat")]
    rewind_conversation: bool,
}

#[derive(Debug, Default, Deserialize)]
struct UpdateSessionEngineBody {
    #[serde(default)]
    engine: Option<String>,
    #[serde(default, alias = "agent")]
    acp_agent: Option<String>,
    #[serde(default, alias = "acp_device_id")]
    acp_device: Option<String>,
    #[serde(default, alias = "acp_mode")]
    mode: Option<String>,
    #[serde(default, alias = "acp_model")]
    model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StopBody {
    #[serde(default, alias = "session")]
    session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SteerBody {
    message: String,
    #[serde(default, alias = "session")]
    session_id: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
    #[serde(default)]
    attachment_paths: Vec<String>,
    #[serde(default)]
    origin_device_id: Option<String>,
    #[serde(default)]
    origin_device_name: Option<String>,
    #[serde(default)]
    origin_platform: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateAgentBody {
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
struct UpdateModelBody {
    model: String,
}

#[derive(Debug, Deserialize)]
struct UpdateReasoningBody {
    reasoning_effort: String,
}

#[derive(Debug, Deserialize)]
struct UpdateEmpowermentBody {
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
struct AgentModelsQuery {
    #[serde(default)]
    probe: Option<String>,
    #[serde(default)]
    refresh: bool,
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

#[derive(Debug, Deserialize)]
struct HubSessionsQuery {
    agent_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HubTasksQuery {
    status: Option<String>,
    kind: Option<String>,
    target_agent_id: Option<String>,
    #[serde(default = "default_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
struct CreateHubTaskBody {
    target_agent_id: String,
    #[serde(default)]
    target_session_id: Option<String>,
    #[serde(default)]
    keep_recent_entries: Option<usize>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    created_by: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    #[serde(default, alias = "session")]
    session_id: Option<String>,
    before_seq: Option<i64>,
    #[serde(default = "default_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
struct SearchHistoryQuery {
    q: String,
    agent_id: Option<String>,
    session_id: Option<String>,
    #[serde(default = "default_search_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
struct RecallMemoryQuery {
    #[serde(default)]
    q: String,
    scope: Option<String>,
    #[serde(default)]
    include_historical: bool,
    #[serde(default = "default_search_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
struct HotMemoryQuery {
    scope: String,
}

#[derive(Debug, Deserialize)]
struct PutHotMemoryBody {
    scope: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct CreateCoreMemoryBody {
    scope: String,
    #[serde(default = "default_core_memory_kind")]
    kind: String,
    content: String,
    #[serde(default = "default_core_memory_tier")]
    tier: String,
    pinned: Option<bool>,
    supersede_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DistillMemoryBody {
    agent_id: String,
    session_id: Option<String>,
    force: Option<bool>,
}

fn default_core_memory_kind() -> String {
    "fact".to_owned()
}

fn default_core_memory_tier() -> String {
    "hot".to_owned()
}

#[derive(Debug, Deserialize)]
struct UpdateTriggerBody {
    trigger: TriggerMode,
}

#[derive(Debug, Deserialize)]
struct SchedulesQuery {
    agent_id: Option<String>,
    #[serde(default)]
    include_inactive: bool,
    #[serde(default = "default_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
struct CreateScheduleBody {
    agent_id: String,
    content: String,
    #[serde(default)]
    delay: Option<ScheduleDelay>,
    #[serde(default)]
    run_at: Option<String>,
    #[serde(default)]
    cron: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    capability: Option<String>,
    #[serde(default)]
    created_by: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DirectLinksQuery {
    agent_id: Option<String>,
    task_id: Option<String>,
    #[serde(default)]
    include_closed: bool,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    50
}

fn default_search_limit() -> usize {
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

async fn health(State(state): State<AppState>) -> Json<Value> {
    let st = state.runtime.runtime_status();
    Json(json!({
        "ok": true,
        "service": "astmora-next-server",
        "env": crate::launcher::resolve_runtime_env(),
        "version": st.version,
        "git_sha": st.git_sha,
        "pid": st.pid,
    }))
}

async fn ready(State(state): State<AppState>) -> Response {
    let st = state.runtime.runtime_status();
    let db_ok = state
        .shared_db
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
        .map(|v| v == 1)
        .unwrap_or(false);
    let is_ready = db_ok && !st.draining;
    let status = if is_ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(json!({
            "ok": is_ready,
            "service": "astmora-next-server",
            "db": if db_ok { "ok" } else { "error" },
            "draining": st.draining,
            "active_turns": st.active_turns,
        })),
    )
        .into_response()
}

async fn prometheus_metrics(State(state): State<AppState>) -> Response {
    let st = state.runtime.runtime_status();
    let db_ready = if state
        .shared_db
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
        .map(|v| v == 1)
        .unwrap_or(false)
    {
        1
    } else {
        0
    };
    let draining = if st.draining { 1 } else { 0 };
    let body = format!(
        "# HELP astmora_server_up Whether astmora-server is running.\n\
         # TYPE astmora_server_up gauge\n\
         astmora_server_up 1\n\
         # HELP astmora_server_db_ready Whether shared SQLite DB passed health check.\n\
         # TYPE astmora_server_db_ready gauge\n\
         astmora_server_db_ready {db_ready}\n\
         # HELP astmora_server_draining Whether server is draining for upgrade/shutdown.\n\
         # TYPE astmora_server_draining gauge\n\
         astmora_server_draining {draining}\n\
         # HELP astmora_server_active_turns Number of in-flight agent turns.\n\
         # TYPE astmora_server_active_turns gauge\n\
         astmora_server_active_turns {}\n\
         # HELP astmora_server_active_forks Number of active fork sub-windows.\n\
         # TYPE astmora_server_active_forks gauge\n\
         astmora_server_active_forks {}\n\
         # HELP astmora_server_active_background_jobs Number of active background jobs.\n\
         # TYPE astmora_server_active_background_jobs gauge\n\
         astmora_server_active_background_jobs {}\n\
         # HELP astmora_server_process_panics_total Observed process panics since start.\n\
         # TYPE astmora_server_process_panics_total counter\n\
         astmora_server_process_panics_total {}\n",
        st.active_turns, st.active_forks, st.active_background_jobs, st.panic_count
    );
    (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
        .into_response()
}

/// `GET /` on the main API listener. The Web UI is served by the dedicated Web
/// Access listener (default :3000); browsers opening the API port get this
/// friendly JSON pointer instead of a bare 404.
async fn api_root_hint(Extension(web_access): Extension<ServerWebAccess>) -> Json<Value> {
    let view = web_access.state_view(false).await;
    Json(json!({
        "service": "astmora-next-server",
        "message": "这是 Astmora 的 API 端口；Web 工作台由独立的 Web Access 监听器伺服。",
        "web": {
            "enabled": view.enabled,
            "running": view.running,
            "port": view.port,
            "url": format!("http://127.0.0.1:{}", view.port),
            "urls": view.urls,
        },
        "health": "/health",
        "hint": if view.running {
            "在浏览器打开 http://127.0.0.1:{port} 即可进入 Web 工作台".replace("{port}", &view.port.to_string())
        } else if crate::web_access::web_access_env_disabled() {
            "Web 工作台已被 ASTMORA_WEB_ACCESS=0 关闭；移除该环境变量或设为 1 后重启即可开启".to_owned()
        } else {
            "Web 工作台未运行；可在本机执行 `astmora web on` 开启（或检查启动日志中的端口占用告警）".to_owned()
        },
    }))
}

async fn runtime_status(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "status": state.runtime.runtime_status(),
    }))
}

fn default_drain_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct RuntimeDrainBody {
    #[serde(default = "default_drain_true")]
    draining: bool,
}

async fn set_runtime_drain(
    State(state): State<AppState>,
    body: Option<Json<RuntimeDrainBody>>,
) -> Json<Value> {
    let draining = body.map(|Json(b)| b.draining).unwrap_or(true);
    let status = state.runtime.set_draining(draining);
    tracing::info!(
        draining,
        idle_for_upgrade = status.idle_for_upgrade,
        active_turns = status.active_turns,
        "updated runtime drain state"
    );
    Json(json!({
        "ok": true,
        "status": status,
    }))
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

async fn list_agents(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let agents = state.runtime.agents().list()?;
    let enriched: Vec<Value> = agents
        .iter()
        .map(|agent| agent_summary_json(&state, agent))
        .collect();
    Ok(Json(json!({ "agents": enriched })))
}

async fn create_agent(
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

async fn list_agent_models(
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

async fn update_agent_model(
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

async fn update_agent_reasoning_effort(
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

async fn update_agent_empowerment(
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

async fn get_agent(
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
struct AvatarQuery {
    #[serde(default)]
    v: Option<String>,
}

async fn get_agent_avatar(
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

async fn upload_agent_avatar(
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

async fn delete_agent_avatar(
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

async fn retire_agent(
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

async fn archive_agent(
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

async fn unarchive_agent(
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

async fn list_project_teams(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let summary = state
        .runtime
        .list_project_teams()
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(summary))
}

async fn provision_project_team(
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

async fn archive_project_team(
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

async fn unarchive_project_team(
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

async fn update_agent_trigger(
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

async fn list_schedules(
    State(state): State<AppState>,
    Query(query): Query<SchedulesQuery>,
) -> Result<Json<Value>, ApiError> {
    let schedules = state.runtime.schedules().list(
        query.agent_id.as_deref(),
        query.include_inactive,
        query.limit,
    )?;
    Ok(Json(json!({ "schedules": schedules })))
}

async fn list_agent_schedules(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<SchedulesQuery>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let schedules =
        state
            .runtime
            .schedules()
            .list(Some(&id), query.include_inactive, query.limit)?;
    Ok(Json(json!({ "schedules": schedules })))
}

async fn create_schedule(
    State(state): State<AppState>,
    Json(body): Json<CreateScheduleBody>,
) -> Result<Json<Value>, ApiError> {
    let target = match body.target.as_deref() {
        Some(raw) => ScheduleTarget::parse(raw)?,
        None => ScheduleTarget::Main,
    };
    let run_at = match body.run_at.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(parse_run_at(raw)?),
        _ => None,
    };
    let created_by = body
        .created_by
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("user")
        .to_owned();
    let schedule = state.runtime.create_schedule(
        CreateScheduleRequest {
            agent_id: body.agent_id,
            target,
            content: body.content,
            capability: body.capability,
            delay: body.delay,
            run_at,
            cron: body.cron,
            created_by,
        },
        None,
    )?;
    Ok(Json(json!({
        "ok": true,
        "schedule": schedule,
    })))
}

async fn cancel_schedule(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let schedule = state.runtime.cancel_schedule(&id, None, None)?;
    Ok(Json(json!({
        "ok": true,
        "schedule": schedule,
    })))
}

fn normalize_client_device_name(raw: &str) -> String {
    let mut s = raw.trim().to_owned();
    loop {
        let trimmed = s.trim_end();
        let next = if let Some(v) = trimmed.strip_suffix("桌面端") {
            v
        } else if trimmed.to_ascii_lowercase().ends_with("(mesh)") {
            &trimmed[..trimmed.len() - 6]
        } else if trimmed.ends_with("（Mesh）") || trimmed.ends_with("（mesh）") {
            &trimmed[..trimmed.len() - "（Mesh）".len()]
        } else {
            break;
        };
        s = next.trim_end().to_owned();
    }
    s.to_ascii_lowercase()
}

fn row_available_acp_count(row: &Value) -> usize {
    row.get("acp_agents")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|item| item.get("available").and_then(Value::as_bool) == Some(true))
                .count()
        })
        .unwrap_or(0)
}

fn merge_mesh_client_into_clients(
    clients: &mut Vec<Value>,
    mesh_row: Value,
    active_work: Option<&str>,
) {
    let mesh_client_id = mesh_row.get("id").and_then(Value::as_str).unwrap_or_default();
    let mesh_node_id = mesh_row
        .get("mesh_node_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mesh_name = mesh_row.get("name").and_then(Value::as_str).unwrap_or_default();
    let mesh_os = mesh_row.get("os").and_then(Value::as_str).unwrap_or_default();
    let mesh_online = mesh_row.get("online").and_then(Value::as_bool) == Some(true);
    let mesh_acp_count = row_available_acp_count(&mesh_row);
    let norm_mesh = normalize_client_device_name(mesh_name);

    let is_active_mesh_work = !mesh_client_id.is_empty() && active_work == Some(mesh_client_id);
    if !is_active_mesh_work {
        if let Some(existing) = clients.iter_mut().find(|existing| {
            if existing.get("online").and_then(Value::as_bool) != Some(true) {
                return false;
            }
            let ex_id = existing.get("id").and_then(Value::as_str).unwrap_or_default();
            let ex_mesh_id = existing
                .get("mesh_node_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !mesh_node_id.is_empty() && (ex_mesh_id == mesh_node_id || ex_id == mesh_node_id) {
                return true;
            }
            if norm_mesh.is_empty() {
                return false;
            }
            let ex_name = existing.get("name").and_then(Value::as_str).unwrap_or_default();
            if normalize_client_device_name(ex_name) != norm_mesh {
                return false;
            }
            let ex_os = existing.get("os").and_then(Value::as_str).unwrap_or_default();
            ex_os.is_empty() || mesh_os.is_empty() || ex_os.eq_ignore_ascii_case(mesh_os)
        }) {
            let ex_id = existing.get("id").and_then(Value::as_str).unwrap_or_default();
            let ex_is_active_work = !ex_id.is_empty() && active_work == Some(ex_id);
            let ex_acp_count = row_available_acp_count(existing);
            let mesh_has_hands = mesh_row.get("hands").and_then(Value::as_bool) == Some(true);
            let ex_has_hands = existing.get("hands").and_then(Value::as_bool) == Some(true);

            // Never paste mesh `acp_agents` onto a native client row because native IDs route
            // through `DeviceHub` rather than `MeshManager`. If the online Mesh row exposes more
            // available ACP agents (and preserves hands capability when needed) and the native row
            // is not pinned as `active_work`, promote the Mesh row as the canonical entry.
            if mesh_online && mesh_acp_count > ex_acp_count && (!ex_has_hands || mesh_has_hands) {
                if !ex_is_active_work {
                    *existing = mesh_row;
                    return;
                }
                if ex_acp_count == 0 {
                    clients.push(mesh_row);
                    return;
                }
            }

            if let Some(obj) = existing.as_object_mut() {
                let missing_mesh_id = obj
                    .get("mesh_node_id")
                    .and_then(Value::as_str)
                    .map(str::is_empty)
                    .unwrap_or(true);
                if missing_mesh_id && !mesh_node_id.is_empty() {
                    obj.insert("mesh_node_id".to_owned(), Value::String(mesh_node_id.to_owned()));
                }
            }
            return;
        }
    }

    clients.push(mesh_row);
}

async fn list_clients(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
) -> Json<Value> {
    let active_work = devices::active_work_client_id(&state.config);
    let native_devices = state.devices.list().unwrap_or_default();
    let mut clients: Vec<Value> = native_devices
        .into_iter()
        .filter(|d| {
            d.hands
                || !d.acp_agents.is_empty()
                || matches!(d.kind.as_str(), "cli" | "desktop")
                || matches!(d.client_type.as_str(), "cli" | "desktop")
        })
        .map(|d| {
            let is_work = active_work.as_deref() == Some(d.id.as_str());
            json!({
                "id": d.id,
                "kind": d.kind,
                "role": if d.hands { "hands" } else { "acp" },
                "name": d.name,
                "workspace": d.workspace.unwrap_or_default(),
                "address": d.device_address,
                "os": d.os.unwrap_or_default(),
                "online": d.online,
                "connections": d.connections,
                "hands": d.hands,
                "acp_agents": d.acp_agents,
                "mesh_node_id": d.mesh_node_id,
                "last_seen": d.last_seen,
                "created_at": d.created_at,
                "work": is_work,
                "source": "native",
            })
        })
        .collect();

    for node in mesh.cached_remote_workbench_nodes() {
        let client_id = format!("{}{}", crate::mesh::MESH_DEVICE_PREFIX, node.node_id);
        let is_work = active_work.as_deref() == Some(client_id.as_str());
        let workspace = mesh.cached_workspace(&node.node_id).unwrap_or_default();
        let acp_agents = mesh.cached_acp_agents(&node.node_id);
        let mesh_row = json!({
            "id": client_id,
            "kind": "mesh",
            "role": "hands",
            "name": if node.name.trim().is_empty() { node.node_id.clone() } else { node.name.clone() },
            "workspace": workspace,
            "address": format!("mesh://{}", &node.node_id[..node.node_id.len().min(12)]),
            "os": node.os,
            "online": node.online,
            "connections": if node.online { 1 } else { 0 },
            "hands": true,
            "fs_hands": true,
            "shell_hands": true,
            "acp_agents": acp_agents,
            "mesh_node_id": node.node_id,
            "last_seen": node.last_seen_at,
            "created_at": node.last_seen_at,
            "work": is_work,
            "source": "mesh",
        });
        merge_mesh_client_into_clients(&mut clients, mesh_row, active_work.as_deref());
    }

    if let Some((_, peers)) = mesh.compute_catalogs() {
        for row in crate::compute_share::shared_client_rows(&peers) {
            let id = row.get("id").and_then(Value::as_str).unwrap_or_default();
            if id.is_empty() || clients.iter().any(|client| client.get("id").and_then(Value::as_str) == Some(id))
            {
                continue;
            }
            merge_mesh_client_into_clients(&mut clients, row, active_work.as_deref());
        }
    }

    Json(json!({ "clients": clients }))
}

/// Extract relative workspace paths referenced as `/api/files/download?path=...` inside a chat
/// message so Android chat photos & overlay screenshots automatically hydrate into multimodal
/// `ImageAttachment`s even when the client only embedded markdown/text attachment URLs.
fn extract_download_attachment_paths(message: &str) -> Vec<String> {
    let marker = "/api/files/download?path=";
    let mut out = Vec::new();
    let mut rest = message;
    while let Some(pos) = rest.find(marker) {
        let after = &rest[pos + marker.len()..];
        let end = after
            .find(|c: char| {
                c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '<' | '>' | '&')
            })
            .unwrap_or(after.len());
        let raw_encoded = &after[..end];
        let decoded = percent_decode_utf8(raw_encoded);
        let trimmed = decoded.trim();
        if !trimmed.is_empty() && !out.iter().any(|p| p == trimmed) {
            out.push(trimmed.to_owned());
        }
        rest = &after[end..];
    }
    out
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn collect_message_images(
    workspace_root: &std::path::Path,
    message: &str,
    mut images: Vec<ImageAttachment>,
    mut attachment_paths: Vec<String>,
) -> Vec<ImageAttachment> {
    for inferred in extract_download_attachment_paths(message) {
        if !attachment_paths.iter().any(|p| p == &inferred) {
            attachment_paths.push(inferred);
        }
    }
    if !attachment_paths.is_empty() {
        images.extend(files::load_workspace_images(
            workspace_root,
            &attachment_paths,
        ));
    }
    images
}

#[derive(Debug, Deserialize)]
struct PutAgentGuideBody {
    content: String,
}

async fn get_agent_guide(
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

async fn put_agent_guide(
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

fn resolve_origin_device(
    headers: &HeaderMap,
    body_id: Option<&str>,
    body_name: Option<&str>,
    body_platform: Option<&str>,
) -> Option<crate::runtime::TurnOriginDevice> {
    let header_str = |key: &str| -> Option<String> {
        headers
            .get(key)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .map(ToOwned::to_owned)
    };
    let clean = |v: Option<&str>| -> Option<String> {
        v.map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .map(ToOwned::to_owned)
    };
    let device_id = clean(body_id).or_else(|| header_str("x-astmora-origin-device-id"))?;
    let device_name = clean(body_name).or_else(|| header_str("x-astmora-origin-device-name"));
    let platform = clean(body_platform).or_else(|| header_str("x-astmora-origin-platform"));
    Some(crate::runtime::TurnOriginDevice {
        device_id,
        device_name,
        platform,
    })
}

/// Single-Brain v5 0-Token chat router for `intelligence-hub` Front Desk tabs (`main` / `chat-*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HubChatRoute {
    /// Ultra-thin Front Desk (7 lightweight tools): trivial greeting, time/date/weather, short
    /// acknowledgment, or pure read-only host-health briefing (`hub_briefing`).
    FrontDeskFast,
    /// Single True Brain (`intelligence-hub:brain-ops`): P0 OwnerLive preemption, cross-tab/cross-device
    /// continuous memory, read-only code/web/KB inspection, and unified `dispatch_work`.
    SingleBrainP0,
}

/// Pure 0-Token allowlist classifier deciding whether a `intelligence-hub` Front Desk message
/// should stay on the ultra-thin 7-tool Front Desk (`FrontDeskFast`) or pass directly into the
/// Single True Brain (`brain-ops`, `SingleBrainP0`).
///
/// Allowlist-first design guarantees zero split-brain on real work or cross-tab follow-ups:
/// only stateless greetings/time/weather and pure host-health status checks stay on Front Desk;
/// EVERYTHING else (code, files, fixes, memory follow-ups, research, images, tasks) goes straight
/// to `brain-ops`.
pub(crate) fn classify_hub_front_desk_route(message: &str, has_images: bool) -> HubChatRoute {
    if has_images {
        return HubChatRoute::SingleBrainP0;
    }
    let trimmed = message
        .trim()
        .strip_prefix("[语音]")
        .unwrap_or(message.trim())
        .trim();
    if trimmed.is_empty() {
        return HubChatRoute::FrontDeskFast;
    }
    let char_len = trimmed.chars().count();
    if char_len > 140 {
        return HubChatRoute::SingleBrainP0;
    }
    let lower = trimmed.to_ascii_lowercase();

    // Any code/file/edit/debug/task/memory-continuation cue ALWAYS goes to Single True Brain.
    const DEEP_CUES: &[&str] = &[
        ".rs", ".ts", ".tsx", ".py", ".js", ".json", ".toml", ".sql", ".sh", ".md", ".yaml",
        ".yml", "/home/", "/tmp/", "src/", "astmora-core", "astmora-app", "gatekeeper",
        "dispatch_work", "session_open", "worktree", "critic", "git ", "cargo", "pytest", "npm ",
        "curl ", "ssh ", "docker", "bug", "fix", "patch", "diff", "commit", "refactor", "audit",
        "redis", "mysql", "postgres", "ttl", "缓存", "代码", "源码", "函数", "行号", "文件",
        "日志", "堆栈", "报错", "修复", "修改", "改一下", "改成", "重构", "审计", "排查", "定位",
        "实现", "编写", "写个", "脚本", "创建", "删除", "编译", "测试", "部署", "重启", "回滚",
        "数据库", "接口", "路由", "配置", "搜索", "调研", "查一下", "记住", "记一下", "记录",
        "备忘", "刚才", "之前", "上次", "继续", "上个", "那个", "代号", "计划", "方案", "架构",
        "分析", "优化", "为什么", "怎么改", "帮我改", "帮我修", "帮我写", "派给", "委派",
    ];
    if DEEP_CUES.iter().any(|cue| lower.contains(cue)) {
        return HubChatRoute::SingleBrainP0;
    }

    // Pure read-only host-health / briefing / pending-decision check stays on Front Desk
    // (1 round of `hub_briefing(include_host_health=true)` with 7 ultra-light tools).
    const BRIEFING_CUES: &[&str] = &[
        "运行情况", "运行状态", "体检", "健康状态", "健康检查", "服务状态", "服务端口",
        "端口", "显存", "gpu", "mesh", "待办", "简报", "审批", "待拍板", "待确认", "负载",
    ];
    if char_len <= 120 && BRIEFING_CUES.iter().any(|cue| lower.contains(cue)) {
        return HubChatRoute::FrontDeskFast;
    }

    // Pure time / date / weather queries (<= 28 chars).
    const TIME_WEATHER_CUES: &[&str] = &[
        "几点", "什么时间", "当前时间", "现在时间", "几号", "星期几", "周几", "天气", "报时",
    ];
    if char_len <= 28 && TIME_WEATHER_CUES.iter().any(|cue| lower.contains(cue)) {
        return HubChatRoute::FrontDeskFast;
    }

    // Pure short greetings / acknowledgments ONLY (<= 14 chars, so words like "收到" or "好的"
    // embedded inside a real instruction never hijack the turn onto Front Desk).
    let stripped = lower.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '。' | '！' | '？' | '!' | '?' | '.' | ',' | '，' | '~' | '～')
    });
    if stripped.chars().count() <= 14 {
        const PURE_GREETINGS: &[&str] = &[
            "hi", "hello", "hey", "ok", "okay", "ping", "早", "嗯", "好", "好的", "收到", "明白",
            "谢谢", "感谢", "辛苦了", "你好", "您好", "早上好", "早安", "午安", "晚上好", "晚安",
            "在吗", "在不在", "傻妞", "哈哈", "测试",
        ];
        if PURE_GREETINGS
            .iter()
            .any(|g| stripped == *g || stripped == format!("傻妞{g}") || stripped == format!("{g}傻妞"))
        {
            return HubChatRoute::FrontDeskFast;
        }
    }

    HubChatRoute::SingleBrainP0
}

/// Mirror a completed `(User, Assistant)` exchange executed on an agent's Single True Brain
/// (`brain-ops` or a concurrent `bg-live-*` auto-fork) back into the caller's tab (`main`/`chat-*`).
/// Returns the persisted `(user_seq, assistant_seq)` in the mirrored tab session so SSE `Done`
/// events can report the tab's real `assistant_seq`.
pub(crate) async fn mirror_single_brain_exchange_to_tab(
    runtime: &Runtime,
    agent_id: &str,
    caller_session_id: &str,
    user_message: &str,
    assistant_reply: &str,
    started_at: chrono::DateTime<chrono::Utc>,
) -> (Option<i64>, Option<i64>) {
    let tab_sid = caller_session_id.trim();
    if tab_sid.is_empty() || tab_sid == crate::domain::BRAIN_OPS_SESSION_ID {
        return (None, None);
    }
    runtime
        .append_exchange_serialized_with_seqs(
            agent_id,
            tab_sid,
            user_message,
            assistant_reply,
            "single_brain_p0_mirror",
            started_at,
        )
        .await
        .unwrap_or((None, None))
}

/// Background Auto Squash Merge: folds a completed concurrent `bg-live-*` branch exchange back
/// into `(agent_id, brain-ops)` (serialized on `brain-ops`'s `session_turn_lock` so an
/// in-flight primary turn is NEVER clobbered) and logs the merge into `shared_memory`.
pub(crate) fn spawn_live_branch_squash_merge(
    runtime: Runtime,
    agent_id: String,
    caller_tab_sid: String,
    branch_sid: String,
    user_message: String,
    assistant_reply: String,
    started_at: chrono::DateTime<chrono::Utc>,
) {
    tokio::spawn(async move {
        let tagged_user = format!("[并发窗口 {caller_tab_sid}] {user_message}");
        let _ = runtime
            .append_exchange_serialized(
                &agent_id,
                crate::domain::BRAIN_OPS_SESSION_ID,
                &tagged_user,
                &assistant_reply,
                "single_brain_live_fork_merge",
                started_at,
            )
            .await;
        let summary_preview: String = assistant_reply.trim().chars().take(240).collect();
        let _ = runtime
            .shared_memory()
            .record_merge(astmora_core::domain::NewBranchMerge {
                agent_id,
                parent_session_id: crate::domain::BRAIN_OPS_SESSION_ID.to_owned(),
                branch_session_id: branch_sid,
                role: "live_branch".to_owned(),
                status: astmora_core::domain::BranchMergeStatus::Done,
                merge_mode: astmora_core::domain::BranchMergeMode::Silent,
                summary: format!("[{caller_tab_sid}] {summary_preview}"),
                facts: Vec::new(),
                artifacts: Vec::new(),
            });
    });
}

async fn agent_chat_sse(
    State(state): State<AppState>,
    Extension(mesh): Extension<crate::mesh::MeshManager>,
    Extension(daemon): Extension<DaemonManager>,
    hub_control: Option<Extension<crate::hub_control::HubControlService>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<ChatBody>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let agent = state.runtime.agents().get(&id)?;
    let port = daemon.loopback_port();
    for hint in [body.model.as_deref(), agent.model.as_deref()]
        .into_iter()
        .flatten()
    {
        if crate::compute_share::parse_share_model_id(hint).is_some() {
            let _ = crate::compute_share::ensure_share_model(&state, &mesh, port, hint).await;
        }
    }
    let images = collect_message_images(
        &state.workspace_root,
        &body.message,
        body.images,
        body.attachment_paths,
    );
    if body.message.trim().is_empty() && images.is_empty() {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            message: "message cannot be empty".into(),
        });
    }

    let (tx, rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let runtime = state.runtime.clone();
    let session_id = normalize_session_id(body.session_id.as_deref(), &id);
    let hub_ctrl = hub_control.map(|Extension(hc)| hc);
    let origin_device = resolve_origin_device(
        &headers,
        body.origin_device_id.as_deref(),
        body.origin_device_name.as_deref(),
        body.origin_platform.as_deref(),
    );
    runtime.set_session_origin_device(&id, &session_id, origin_device.clone());

    let is_hub = id == crate::domain::HUB_AGENT_ID;
    let is_front_tab =
        session_id == crate::domain::MAIN_SESSION_ID || session_id.starts_with("chat-");
    let is_direct_brain = session_id == crate::domain::BRAIN_OPS_SESSION_ID;
    // Universal Single-Brain v6:
    // - `intelligence-hub`: pure greetings/time/host-health stay on the 7-tool Front Desk
    //   (+ 0-latency mirror into `brain-ops`); everything else passes straight into `brain-ops`.
    // - ALL specialist agents: every interactive window (`main` / `chat-*`) passes directly into
    //   that specialist's Single True Brain (`brain-ops`) or concurrent `bg-live-*` auto-fork!
    let route_to_single_brain = is_front_tab
        && runtime.runtime_policy().split_front_back_planes
        && (!is_hub
            || classify_hub_front_desk_route(&body.message, !images.is_empty())
                == HubChatRoute::SingleBrainP0);

    // Steer active turn (routing cleanly to either `brain-ops` or a concurrent `bg-live-*` fork).
    let bridged_steer_target = if is_front_tab {
        hub_ctrl
            .as_ref()
            .and_then(|hc| hc.resolve_p0_bridge_target(&id, &session_id))
            .filter(|exec_sid| runtime.is_session_running(&id, exec_sid))
    } else {
        None
    };
    if body.steer
        && !body.interrupt
        && (bridged_steer_target.is_some() || runtime.is_session_running(&id, &session_id))
    {
        let target_sid = bridged_steer_target
            .as_deref()
            .unwrap_or(session_id.as_str());
        let preview = body.message.trim().to_owned();
        let queue_len = runtime.steer(&id, target_sid, body.message, images);
        let _ = tx.send(RuntimeEvent::SteerQueued {
            session_id,
            message: preview,
            pending_count: queue_len,
        });
        drop(tx);
    } else if route_to_single_brain {
        if body.interrupt {
            let prev_target = hub_ctrl
                .as_ref()
                .and_then(|hc| hc.resolve_p0_bridge_target(&id, &session_id))
                .unwrap_or_else(|| crate::domain::BRAIN_OPS_SESSION_ID.to_owned());
            let _ = runtime.stop(&id, &prev_target);
        }
        let (exec_sid, is_auto_fork, p0_guard) = match hub_ctrl
            .as_ref()
            .map(|hc| hc.acquire_p0_exec_target(&id, &session_id))
        {
            Some(crate::hub_control::P0ExecAllocation::PrimaryBrain { guard }) => (
                crate::domain::BRAIN_OPS_SESSION_ID.to_owned(),
                false,
                Some(guard),
            ),
            Some(crate::hub_control::P0ExecAllocation::AutoFork {
                branch_session_id,
                guard,
            }) => (branch_session_id, true, Some(guard)),
            None => (crate::domain::BRAIN_OPS_SESSION_ID.to_owned(), false, None),
        };
        runtime.set_session_origin_device(&id, &exec_sid, origin_device);
        let target_agent_id = id.clone();
        let caller_sid = session_id.clone();
        let user_msg = body.message.clone();
        let started_at = chrono::Utc::now();
        let req = TurnRequest {
            agent_id: id,
            session_id: exec_sid.clone(),
            message: body.message,
            images,
            model_override: body.model,
        };
        tokio::spawn(async move {
            let _p0_guard = p0_guard;
            if is_auto_fork {
                if let Err(err) = runtime
                    .create_live_branch_session(&target_agent_id, &exec_sid)
                    .await
                {
                    let _ = tx.send(RuntimeEvent::Error {
                        session_id: caller_sid,
                        message: format!("create concurrent live branch failed: {err}"),
                    });
                    return;
                }
            } else {
                let _ = runtime
                    .sessions()
                    .load_or_create_hub_mind(&target_agent_id, crate::domain::BRAIN_OPS_SESSION_ID)
                    .await;
            }

            let (brain_tx, mut brain_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
            let sse_tx = tx.clone();
            let fwd_from = exec_sid.clone();
            let fwd_to = caller_sid.clone();
            let forward_handle = tokio::spawn(async move {
                let mut held_done: Option<RuntimeEvent> = None;
                let mut saw_error = false;
                let mut tool_steps = 0usize;
                while let Some(ev) = brain_rx.recv().await {
                    let rewritten = ev.with_rewritten_session_id(&fwd_from, &fwd_to);
                    match &rewritten {
                        RuntimeEvent::Done { .. } => {
                            held_done = Some(rewritten);
                        }
                        RuntimeEvent::Error { .. } => {
                            saw_error = true;
                            let _ = sse_tx.send(rewritten);
                        }
                        RuntimeEvent::ToolResult { .. } => {
                            tool_steps += 1;
                            let _ = sse_tx.send(rewritten);
                        }
                        _ => {
                            let _ = sse_tx.send(rewritten);
                        }
                    }
                }
                (held_done, saw_error, tool_steps)
            });

            let turn_res = runtime.run_turn(req, Some(brain_tx)).await;
            let (held_done, saw_error, tool_steps) = forward_handle
                .await
                .unwrap_or((None, false, 0));
            match turn_res {
                Ok(outcome) => {
                    let (_mirrored_user_seq, mirrored_assistant_seq) =
                        mirror_single_brain_exchange_to_tab(
                            &runtime,
                            &target_agent_id,
                            &caller_sid,
                            &user_msg,
                            &outcome.content,
                            started_at,
                        )
                        .await;
                    if let Some(mut done_ev) = held_done {
                        if let (
                            RuntimeEvent::Done {
                                ref mut assistant_seq,
                                ..
                            },
                            Some(tab_seq),
                        ) = (&mut done_ev, mirrored_assistant_seq)
                        {
                            *assistant_seq = Some(tab_seq);
                        }
                        let _ = tx.send(done_ev);
                    }
                    if is_auto_fork {
                        let _ = runtime.close_session(&target_agent_id, &exec_sid).await;
                        let _ = runtime
                            .sessions()
                            .close_and_remove(&target_agent_id, &exec_sid)
                            .await;
                        spawn_live_branch_squash_merge(
                            runtime.clone(),
                            target_agent_id,
                            caller_sid,
                            exec_sid,
                            user_msg,
                            outcome.content,
                            started_at,
                        );
                    }
                }
                Err(err) => {
                    let err_text = err.to_string();
                    let lower = err_text.to_ascii_lowercase();
                    let is_cancelled = lower.contains("cancel")
                        || lower.contains("stopped")
                        || lower.contains("abort")
                        || err_text.contains("已停止")
                        || err_text.contains("中断");
                    let notice = if is_cancelled {
                        if tool_steps > 0 {
                            format!(
                                "⚠️ 本轮执行已中断（{err_text}；已保留此前完成的 {tool_steps} 次工具调用结果）。直接发送「继续」即可接着往下处理，无需重查。"
                            )
                        } else {
                            format!(
                                "⚠️ 本轮执行已中断（{err_text}）。直接发送「继续」即可重试。"
                            )
                        }
                    } else if tool_steps > 0 {
                        format!(
                            "⚠️ 本轮执行失败：{err_text}（已保留此前完成的 {tool_steps} 次工具调用结果）。直接发送「继续」可接着重试。"
                        )
                    } else {
                        format!("⚠️ 本轮执行失败：{err_text}。直接发送「继续」可重试。")
                    };
                    if !is_auto_fork {
                        let _ = runtime
                            .close_unclosed_turn_with_notice(&target_agent_id, &exec_sid, &notice)
                            .await;
                    }
                    let (_mirrored_user_seq, mirrored_assistant_seq) =
                        mirror_single_brain_exchange_to_tab(
                            &runtime,
                            &target_agent_id,
                            &caller_sid,
                            &user_msg,
                            &notice,
                            started_at,
                        )
                        .await;
                    if !saw_error {
                        let _ = tx.send(RuntimeEvent::Error {
                            session_id: caller_sid.clone(),
                            message: notice.clone(),
                        });
                    }
                    if let Some(mut done_ev) = held_done {
                        if let (
                            RuntimeEvent::Done {
                                ref mut assistant_seq,
                                ..
                            },
                            Some(tab_seq),
                        ) = (&mut done_ev, mirrored_assistant_seq)
                        {
                            *assistant_seq = Some(tab_seq);
                        }
                        let _ = tx.send(done_ev);
                    }
                    if is_auto_fork {
                        let _ = runtime.close_session(&target_agent_id, &exec_sid).await;
                        let _ = runtime
                            .sessions()
                            .close_and_remove(&target_agent_id, &exec_sid)
                            .await;
                    }
                }
            }
        });
    } else {
        if body.interrupt {
            let _ = runtime.stop(&id, &session_id);
        } else if is_direct_brain {
            if let Some(ref hc) = hub_ctrl {
                hc.preempt_agent_brain_for_owner(&id);
            }
        }
        let direct_brain_guard = if is_direct_brain {
            hub_ctrl
                .as_ref()
                .map(|hc| hc.enter_p0_owner_bridge(&id, &session_id))
        } else {
            None
        };
        let mirror_front_desk_to_brain =
            is_hub && is_front_tab && runtime.runtime_policy().split_front_back_planes;
        let user_msg_for_mirror = body.message.clone();
        let tab_sid_for_mirror = session_id.clone();
        let started_at = chrono::Utc::now();
        let req = TurnRequest {
            agent_id: id,
            session_id,
            message: body.message,
            images,
            model_override: body.model,
        };

        tokio::spawn(async move {
            let _p0_guard = direct_brain_guard;
            let turn_res = runtime.run_turn(req, Some(tx)).await;
            // 0-latency post-Done sync: mirror Hub `FrontDeskFast` replies into `brain-ops`
            // so 100% of interactions across ALL tabs share seamless continuity.
            if mirror_front_desk_to_brain {
                if let Ok(outcome) = turn_res {
                    if !outcome.content.trim().is_empty() {
                        let rt_mirror = runtime.clone();
                        let tagged_user =
                            format!("[前台快答 {tab_sid_for_mirror}] {user_msg_for_mirror}");
                        let reply = outcome.content;
                        tokio::spawn(async move {
                            let _ = rt_mirror
                                .append_exchange_serialized(
                                    crate::domain::HUB_AGENT_ID,
                                    crate::domain::BRAIN_OPS_SESSION_ID,
                                    &tagged_user,
                                    &reply,
                                    "front_desk_mirror",
                                    started_at,
                                )
                                .await;
                        });
                    }
                }
            }
        });
    }

    let stream = UnboundedReceiverStream::new(rx).map(|ev| {
        let payload = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
        Ok(Event::default().data(payload))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Debug, Default, Deserialize)]
struct SessionStreamResumeQuery {
    #[serde(default)]
    after_seq: u64,
}

/// `GET /api/agent/{id}/sessions/{session_id}/stream?after_seq=<u64>`
/// Replays buffered frames from `RunReplayHub` with `seq > after_seq` and seamlessly tails live
/// frames for the active turn until completion (M2 attach-mode stream resumability).
async fn agent_session_stream_resume(
    State(state): State<AppState>,
    Extension(replay_hub): Extension<std::sync::Arc<ws::RunReplayHub>>,
    Path((id, session_id)): Path<(String, String)>,
    Query(query): Query<SessionStreamResumeQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let clean_sid = normalize_session_id(Some(&session_id), &id);

    // Subscribe BEFORE snapshotting so no live frame is missed between replay and live tail.
    let mut live_rx = replay_hub.subscribe();
    let (_max_seq, buffered) = replay_hub.replay_snapshot(&id, &clean_sid);
    let is_active = state.runtime.is_session_active(&id, &clean_sid);

    let (tx, rx) = mpsc::unbounded_channel::<Value>();
    let target_agent = id.clone();
    let target_session = clean_sid.clone();
    let after_seq = query.after_seq;

    tokio::spawn(async move {
        let mut last_sent = after_seq;
        let mut saw_terminal = false;
        for frame in buffered {
            if frame.seq <= last_sent {
                continue;
            }
            last_sent = frame.seq;
            let ty = frame.event.get("type").and_then(Value::as_str).unwrap_or("");
            if ty == "done" || ty == "error" {
                saw_terminal = true;
            }
            if tx
                .send(json!({
                    "seq": frame.seq,
                    "replay": true,
                    "event": frame.event,
                }))
                .is_err()
            {
                return;
            }
        }
        if !is_active || saw_terminal {
            let _ = tx.send(json!({
                "seq": last_sent,
                "replay_end": true,
                "active": false,
            }));
            return;
        }
        let _ = tx.send(json!({
            "seq": last_sent,
            "replay_end": true,
            "active": true,
        }));
        loop {
            match live_rx.recv().await {
                Ok(frame) => {
                    if frame.agent_id != target_agent
                        || frame.session_id != target_session
                        || frame.seq <= last_sent
                    {
                        continue;
                    }
                    last_sent = frame.seq;
                    let ty = frame.event.get("type").and_then(Value::as_str).unwrap_or("");
                    let terminal = ty == "done" || ty == "error";
                    if tx
                        .send(json!({
                            "seq": frame.seq,
                            "replay": false,
                            "event": frame.event,
                        }))
                        .is_err()
                    {
                        return;
                    }
                    if terminal {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });

    let stream = UnboundedReceiverStream::new(rx).map(|val| {
        let payload = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
        Ok(Event::default().data(payload))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

async fn steer_agent(
    State(state): State<AppState>,
    hub_control: Option<Extension<crate::hub_control::HubControlService>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<SteerBody>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let images = collect_message_images(
        &state.workspace_root,
        &body.message,
        body.images,
        body.attachment_paths,
    );
    if body.message.trim().is_empty() && images.is_empty() {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            message: "message cannot be empty".into(),
        });
    }
    let session_id = normalize_session_id(body.session_id.as_deref(), &id);
    let target_session_id = hub_control
        .as_ref()
        .and_then(|Extension(hc)| hc.resolve_p0_bridge_target(&id, &session_id))
        .unwrap_or_else(|| session_id.clone());
    if let Some(origin) = resolve_origin_device(
        &headers,
        body.origin_device_id.as_deref(),
        body.origin_device_name.as_deref(),
        body.origin_platform.as_deref(),
    ) {
        state
            .runtime
            .set_session_origin_device(&id, &target_session_id, Some(origin));
    }
    let queue_len = state
        .runtime
        .steer(&id, &target_session_id, body.message, images);
    Ok(Json(json!({
        "ok": true,
        "agent_id": id,
        "session_id": session_id,
        "queued": queue_len > 0,
        "queue_len": queue_len,
    })))
}

async fn stop_agent(
    State(state): State<AppState>,
    hub_control: Option<Extension<crate::hub_control::HubControlService>>,
    Path(id): Path<String>,
    body: Option<Json<StopBody>>,
) -> Json<Value> {
    let raw_sid = body.and_then(|Json(b)| b.session_id);
    let session_id = normalize_session_id(raw_sid.as_deref(), &id);
    let bridged_target = hub_control
        .as_ref()
        .and_then(|Extension(hc)| hc.resolve_p0_bridge_target(&id, &session_id));
    let mut stopped = state.runtime.stop(&id, &session_id);
    if let Some(exec_sid) = bridged_target {
        if exec_sid != session_id {
            stopped = state.runtime.stop(&id, &exec_sid) || stopped;
        }
    }
    Json(json!({
        "ok": true,
        "agent_id": id,
        "session_id": session_id,
        "stopped": stopped,
    }))
}

async fn list_sessions(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let sessions = state.runtime.sessions().list(&id)?;
    Ok(Json(json!({
        "sessions": annotate_sessions_with_live_status(&state.runtime, &id, &sessions)
    })))
}

async fn create_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<CreateSessionBody>>,
) -> Result<Json<Value>, ApiError> {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (session, worktree_rec) = match req
        .from_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_source) => {
            let source_sid = normalize_session_id(Some(raw_source), &id);
            let forked = state
                .runtime
                .fork_chat_session(&id, &source_sid, req.through_seq, title)
                .await?;
            (forked, None)
        }
        None => {
            state
                .runtime
                .create_chat_session_with_options(&id, title, req.worktree)
                .await?
        }
    };
    let sessions = state.runtime.sessions().list(&id)?;
    Ok(Json(json!({
        "ok": true,
        "session": session.summary_view(),
        "sessions": sessions,
        "worktree": worktree_rec,
    })))
}

async fn update_session_engine(
    State(state): State<AppState>,
    Path((id, raw_session_id)): Path<(String, String)>,
    Json(body): Json<UpdateSessionEngineBody>,
) -> Result<Json<Value>, ApiError> {
    let session_id = normalize_session_id(Some(&raw_session_id), &id);
    let engine = if let Some(raw_engine) = body
        .engine
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if raw_engine.eq_ignore_ascii_case("acp") {
            if let Some(raw_acp) = body
                .acp_agent
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let spec = if raw_acp.len() > 4 && raw_acp[..4].eq_ignore_ascii_case("acp:") {
                    raw_acp.to_owned()
                } else {
                    format!("acp:{raw_acp}")
                };
                SessionEngine::parse(&spec)?
            } else {
                SessionEngine::parse(raw_engine)?
            }
        } else {
            SessionEngine::parse(raw_engine)?
        }
    } else if let Some(raw_acp) = body
        .acp_agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let spec = if raw_acp.len() > 4 && raw_acp[..4].eq_ignore_ascii_case("acp:") {
            raw_acp.to_owned()
        } else {
            format!("acp:{raw_acp}")
        };
        SessionEngine::parse(&spec)?
    } else {
        SessionEngine::Api
    };
    let acp_mode = body.mode.map(Some);
    let acp_model = body.model.map(Some);
    let acp_device = body
        .acp_device
        .as_deref()
        .map(|raw| astmora_core::domain::normalize_acp_device_field(Some(raw)));
    let updated = state
        .runtime
        .set_session_acp_config(&id, &session_id, engine, acp_mode, acp_model, acp_device)
        .await?;
    let sessions = state.runtime.sessions().list(&id)?;
    Ok(Json(json!({
        "ok": true,
        "session": updated.summary_view(),
        "sessions": sessions,
    })))
}

#[derive(Debug, Deserialize)]
struct UpdateSessionTargetBody {
    #[serde(default)]
    target_device: Option<String>,
}

async fn update_session_target(
    State(state): State<AppState>,
    Path((id, raw_session_id)): Path<(String, String)>,
    Json(body): Json<UpdateSessionTargetBody>,
) -> Result<Json<Value>, ApiError> {
    let session_id = normalize_session_id(Some(&raw_session_id), &id);
    let target = body
        .target_device
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("server"))
        .map(ToOwned::to_owned);
    let updated = state
        .runtime
        .set_session_target_device(&id, &session_id, target.clone())
        .await?;
    let sessions = state.runtime.sessions().list(&id)?;
    let acp_agents = state
        .runtime
        .list_acp_agents_for_device(updated.target_device.as_deref());
    Ok(Json(json!({
        "ok": true,
        "session": updated.summary_view(),
        "sessions": sessions,
        "acp_agents": acp_agents,
    })))
}

async fn get_session(
    State(state): State<AppState>,
    Path((id, session_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let session = if session_id == MAIN_SESSION_ID {
        let _ = state.runtime.agents().get(&id)?;
        state.runtime.sessions().load_or_create_main(&id).await?
    } else if astmora_core::domain::is_hub_mind_session_id(&session_id) {
        let _ = state.runtime.agents().get(&id)?;
        state
            .runtime
            .sessions()
            .load_or_create_hub_mind(&id, &session_id)
            .await?
    } else {
        state.runtime.sessions().get(&id, &session_id).await?
    };
    Ok(Json(json!({ "session": session })))
}

#[derive(Debug, Deserialize)]
struct ContextInspectQuery {
    #[serde(default)]
    include_messages: bool,
}

async fn get_session_context(
    State(state): State<AppState>,
    Path((id, session_id)): Path<(String, String)>,
    Query(query): Query<ContextInspectQuery>,
) -> Result<Json<Value>, ApiError> {
    let assembled = state
        .runtime
        .inspect_session_context(&id, &session_id)
        .await?;
    let tool_names: Vec<&str> = assembled.tools.iter().map(|t| t.name.as_str()).collect();
    let mut payload = json!({
        "agent_id": id,
        "session_id": session_id,
        "budget": assembled.budget,
        "tool_names": tool_names,
        "message_count": assembled.messages.len(),
    });
    if query.include_messages {
        payload["system_prompt"] = json!(assembled.system_prompt);
        payload["messages"] = serde_json::to_value(&assembled.messages).unwrap_or(json!([]));
    } else {
        let preview: String = assembled.system_prompt.chars().take(400).collect();
        payload["system_preview"] = json!(preview);
    }
    Ok(Json(payload))
}

#[derive(Debug, Default, Deserialize)]
struct TraceQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    trace_id: Option<String>,
}

async fn get_session_trace(
    State(state): State<AppState>,
    Path((id, raw_session_id)): Path<(String, String)>,
    Query(query): Query<TraceQuery>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let session_id = normalize_session_id(Some(&raw_session_id), &id);
    let lim = query.limit.unwrap_or(200).clamp(1, 2000);
    let summary = state
        .runtime
        .archive()
        .summarize_session_trace(&id, &session_id, lim)?;
    let spans = if let Some(tid) = query
        .trace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        state.runtime.archive().list_trace_spans_by_trace(tid)?
    } else {
        state
            .runtime
            .archive()
            .list_trace_spans(&id, &session_id, lim)?
    };
    Ok(Json(json!({
        "agent_id": id,
        "session_id": session_id,
        "summary": summary,
        "spans": spans,
    })))
}

#[derive(Debug, Default, Deserialize)]
struct ExportReplayBody {
    #[serde(default)]
    limit: Option<usize>,
}

async fn export_session_replay(
    State(state): State<AppState>,
    Path((id, raw_session_id)): Path<(String, String)>,
    body: Option<Json<ExportReplayBody>>,
) -> Result<Json<Value>, ApiError> {
    let agent = state.runtime.agents().get(&id)?;
    let session_id = normalize_session_id(Some(&raw_session_id), &id);
    let lim = body
        .and_then(|Json(b)| b.limit)
        .unwrap_or(400)
        .clamp(1, 2000);
    let archive = state.runtime.archive().clone();
    let model = agent.model.clone();
    let bundle = tokio::task::spawn_blocking(move || {
        archive.export_sanitized_replay(&id, &session_id, model.as_deref(), lim)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("export replay task failed: {e}")))??;
    Ok(Json(serde_json::to_value(bundle).unwrap_or_default()))
}

#[derive(Debug, Default, Deserialize)]
struct TraceDiagnoseQuery {
    days: Option<i64>,
    limit: Option<usize>,
}

async fn get_trace_diagnose(
    State(state): State<AppState>,
    Query(query): Query<TraceDiagnoseQuery>,
) -> Result<Json<Value>, ApiError> {
    let days = query.days.unwrap_or(7).clamp(1, 90);
    let limit = query.limit.unwrap_or(20).clamp(1, 50);
    let report = state
        .runtime
        .archive()
        .diagnose_trace_pain_points(days, limit)?;
    Ok(Json(json!({
        "ok": true,
        "diagnose": report,
    })))
}

#[derive(Debug, Deserialize)]
struct EventsStreamQuery {
    agent_id: Option<String>,
    session_id: Option<String>,
}

async fn stream_events_sse(
    State(state): State<AppState>,
    Query(query): Query<EventsStreamQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.runtime.subscribe_events();
    let agent_filter = query
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let session_filter = query
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let stream = futures::stream::unfold(rx, move |mut rx| {
        let agent_filter = agent_filter.clone();
        let session_filter = session_filter.clone();
        async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if let Some(ref aid) = agent_filter {
                            if ev.agent_id != *aid {
                                continue;
                            }
                        }
                        if let Some(ref sid) = session_filter {
                            let matched = ev.event.session_id() == Some(sid.as_str())
                                || ev.event.parent_session_id() == Some(sid.as_str());
                            if !matched {
                                continue;
                            }
                        }
                        let payload = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
                        return Some((Ok::<Event, Infallible>(Event::default().data(payload)), rx));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        }
    });

    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn list_agent_forks(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let forks = state.runtime.list_forks(Some(&id));
    Ok(Json(json!({ "forks": forks })))
}

async fn close_session(
    State(state): State<AppState>,
    Path((id, session_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let cancelled_running = state.runtime.close_session(&id, &session_id).await?;
    Ok(Json(json!({
        "ok": true,
        "agent_id": id,
        "session_id": session_id,
        "cancelled_running": cancelled_running,
    })))
}

/// `POST /api/agent/{id}/sessions/{session_id}/retire`: mark a migrated-away session as
/// `retired` (terminal for scheduling; patrol/auto-compact/issue window reuse all skip it).
/// Optional JSON body: `{ "note": "business moved to chat-xxx" }`.
async fn retire_session(
    State(state): State<AppState>,
    Path((id, session_id)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let note = body
        .as_ref()
        .and_then(|Json(v)| v.get("note"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let session = state
        .runtime
        .retire_session(&id, &session_id, note)
        .await?;
    Ok(Json(json!({
        "ok": true,
        "agent_id": id,
        "session_id": session_id,
        "status": session.status,
    })))
}

async fn hub_list_sessions(
    State(state): State<AppState>,
    Query(query): Query<HubSessionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let sessions = state
        .runtime
        .inspect_sessions(query.agent_id.as_deref())
        .await?;
    let values: Vec<Value> = sessions
        .into_iter()
        .map(|s| serde_json::to_value(s).unwrap_or_else(|_| json!({})))
        .collect();
    Ok(Json(json!({
        "sessions": annotate_session_values_with_live_status(&state.runtime, None, values)
    })))
}

async fn hub_list_tasks(
    State(state): State<AppState>,
    Query(query): Query<HubTasksQuery>,
) -> Result<Json<Value>, ApiError> {
    let status = query.status.as_deref().map(HubTaskStatus::parse);
    let kind = query.kind.as_deref().map(HubTaskKind::parse);
    let tasks =
        state
            .runtime
            .tasks()
            .list(status, kind, query.target_agent_id.as_deref(), query.limit)?;
    Ok(Json(json!({ "tasks": tasks })))
}

async fn hub_get_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    match state.runtime.tasks().get(&task_id)? {
        Some(task) => Ok(Json(json!({ "task": task }))),
        None => Err(ApiError {
            status: StatusCode::NOT_FOUND,
            message: format!("task not found: {task_id}"),
        }),
    }
}

async fn hub_create_task(
    State(state): State<AppState>,
    Json(body): Json<CreateHubTaskBody>,
) -> Result<Json<Value>, ApiError> {
    let target_sid = body
        .target_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MAIN_SESSION_ID);
    let created_by = body
        .created_by
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("manual");
    let (task, created) = state
        .runtime
        .schedule_compact_task(
            &body.target_agent_id,
            target_sid,
            created_by,
            body.keep_recent_entries,
            body.reason.as_deref(),
            None,
        )
        .await?;
    Ok(Json(json!({
        "ok": true,
        "created": created,
        "task": task,
    })))
}

async fn hub_patrol(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let tasks = state
        .runtime
        .patrol_and_schedule_compacts("hub_patrol", None)
        .await?;
    Ok(Json(json!({
        "ok": true,
        "scheduled_count": tasks.len(),
        "tasks": tasks,
    })))
}

async fn hub_list_direct_links(
    State(state): State<AppState>,
    Query(query): Query<DirectLinksQuery>,
) -> Result<Json<Value>, ApiError> {
    let links = state.runtime.collab().list_links(
        query.agent_id.as_deref(),
        query.task_id.as_deref(),
        query.include_closed,
        query.limit,
    )?;
    Ok(Json(json!({ "links": links })))
}

async fn list_capability_blueprints(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let blueprints = state.runtime.capabilities().list_blueprints()?;
    Ok(Json(json!({ "blueprints": blueprints })))
}

async fn get_capability_blueprint(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    match state.runtime.capabilities().load_blueprint(&id)? {
        Some(blueprint) => Ok(Json(json!({ "blueprint": blueprint }))),
        None => Err(ApiError {
            status: StatusCode::NOT_FOUND,
            message: format!("blueprint not found: {id}"),
        }),
    }
}

async fn list_capability_mcp(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let mcp_servers = list_mcp_servers(state.runtime.agents().paths())?;
    Ok(Json(json!({ "mcp_servers": mcp_servers })))
}

#[derive(Debug, Deserialize)]
struct UpsertCapabilityMcpBody {
    id: String,
    #[serde(default)]
    transport: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    env_keys: Vec<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn upsert_capability_mcp(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端添加或修改 MCP 服务",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: UpsertCapabilityMcpBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?;
    let id = body.id.trim().to_owned();
    let existing_list = list_mcp_servers(state.runtime.agents().paths())?;
    if let Some(existing) = existing_list.iter().find(|s| s.id == id) {
        if let Some(ref owner) = existing.plugin_id {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("MCP 服务 `{id}` 由应用或技能 `{owner}` 自动托管，请勿手工覆盖"),
            ));
        }
    }
    let transport_raw = body
        .transport
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if body.url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
                "http"
            } else {
                "stdio"
            }
        });
    let transport = McpTransport::parse(transport_raw)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let spec = McpServerSpec {
        id,
        transport,
        description: body.description.unwrap_or_default().trim().to_owned(),
        command: body
            .command
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        args: body.args,
        url: body
            .url
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        env_keys: body.env_keys,
        plugin_id: None,
        enabled: body.enabled.unwrap_or(true),
        updated_at: chrono::Utc::now(),
    };
    let (saved, _) = connect_mcp_server(
        state.runtime.agents().paths(),
        state.runtime.capabilities(),
        spec,
    )?;
    Ok(Json(json!({
        "ok": true,
        "mcp_server": saved,
    })))
}

#[derive(Debug, Deserialize)]
struct PatchCapabilityMcpBody {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    env_keys: Option<Vec<String>>,
}

async fn patch_capability_mcp(
    State(state): State<AppState>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端修改 MCP 服务",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: PatchCapabilityMcpBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?;
    let existing_list = list_mcp_servers(state.runtime.agents().paths())?;
    let mut spec = existing_list
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("未找到 MCP 服务 `{id}`")))?;
    if let Some(ref owner) = spec.plugin_id {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("MCP 服务 `{id}` 由应用或技能 `{owner}` 自动托管，请前往对应应用或技能修改"),
        ));
    }
    if let Some(en) = body.enabled {
        spec.enabled = en;
    }
    if let Some(desc) = body.description {
        spec.description = desc.trim().to_owned();
    }
    if let Some(cmd) = body.command {
        let trimmed = cmd.trim().to_owned();
        spec.command = (!trimmed.is_empty()).then_some(trimmed);
    }
    if let Some(args) = body.args {
        spec.args = args;
    }
    if let Some(url) = body.url {
        let trimmed = url.trim().to_owned();
        spec.url = (!trimmed.is_empty()).then_some(trimmed);
    }
    if let Some(env_keys) = body.env_keys {
        spec.env_keys = env_keys;
    }
    spec.updated_at = chrono::Utc::now();
    let (saved, _) = connect_mcp_server(
        state.runtime.agents().paths(),
        state.runtime.capabilities(),
        spec,
    )?;
    Ok(Json(json!({
        "ok": true,
        "mcp_server": saved,
    })))
}

async fn delete_capability_mcp(
    State(state): State<AppState>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端删除 MCP 服务",
        ));
    }
    let removed = remove_mcp_server(state.runtime.agents().paths(), &id)?;
    if !removed {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("未找到 MCP 服务 `{id}`"),
        ));
    }
    Ok(Json(json!({ "ok": true, "id": id })))
}

async fn probe_capability_mcp(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let probe = state.runtime.probe_mcp_server(&id).await?;
    Ok(Json(json!({
        "ok": true,
        "probe": probe,
    })))
}

async fn list_agent_history(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let norm_sid = query
        .session_id
        .as_deref()
        .map(|s| normalize_session_id(Some(s), &id));
    let rows = state.runtime.archive().list_session_history(
        &id,
        norm_sid.as_deref(),
        query.limit,
        query.before_seq,
    )?;
    Ok(Json(json!({ "history": rows })))
}

async fn search_history(
    State(state): State<AppState>,
    Query(query): Query<SearchHistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let rows = state.runtime.archive().search_history(
        &query.q,
        query.agent_id.as_deref(),
        query.session_id.as_deref(),
        query.limit,
    )?;
    Ok(Json(json!({ "results": rows })))
}

async fn recall_memories(
    State(state): State<AppState>,
    Query(query): Query<RecallMemoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let scopes = match query
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(vec![MemoryScope::parse(raw)?.as_key()]),
        None => None,
    };
    let embedder = state.runtime.memory_embedder();
    let model_key = embedder.model_key().to_owned();
    let qvec = if embedder.is_enabled() && !query.q.trim().is_empty() {
        embedder
            .embed_query_with_timeout(&query.q, std::time::Duration::from_millis(1_200))
            .await
    } else {
        None
    };
    let qvec_ref = qvec.as_deref().map(|v| (model_key.as_str(), v));
    let retrieval_mode = if qvec_ref.is_some() {
        "hybrid_rrf"
    } else {
        "fts5"
    };
    let records = state.runtime.memory().recall_hybrid(
        &query.q,
        qvec_ref,
        scopes.as_deref(),
        query.include_historical,
        query.limit,
    )?;
    Ok(Json(json!({
        "records": records,
        "retrieval_mode": retrieval_mode,
    })))
}

async fn create_or_supersede_memory(
    State(state): State<AppState>,
    Json(body): Json<CreateCoreMemoryBody>,
) -> Result<Json<Value>, ApiError> {
    let scope = MemoryScope::parse(&body.scope)?;
    let kind = MemoryKind::parse(&body.kind);
    let tier = MemoryTier::parse(&body.tier);
    let opts = MemoryWriteOptions {
        pinned: body.pinned,
        supersede_id: body
            .supersede_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        origin: Some("manual".to_owned()),
        ..Default::default()
    };
    let had_no_supersede = opts.supersede_id.is_none();
    let (record, action, superseded_id) = state.runtime.memory().write_memory_with_options(
        &scope,
        kind,
        &body.content,
        tier,
        opts,
    )?;

    let mut similar_existing = Vec::new();
    if action == "ADD" && had_no_supersede {
        let embedder = state.runtime.memory_embedder();
        let model_key = embedder.model_key().to_owned();
        let qvec = if embedder.is_enabled() {
            embedder
                .embed_text_with_timeout(&record.content, std::time::Duration::from_millis(350))
                .await
        } else {
            None
        };
        let qvec_ref = qvec.as_deref().map(|v| (model_key.as_str(), v));
        similar_existing = state
            .runtime
            .memory()
            .find_similar_active(&scope, &record.content, qvec_ref, Some(&record.id), 3)
            .unwrap_or_default();
        if let Some(vec) = qvec {
            let _ = state
                .runtime
                .memory()
                .upsert_vector(&record.id, &model_key, &vec);
        } else {
            state
                .runtime
                .embed_memory_record_async(record.id.clone(), record.content.clone());
        }
    } else if action == "ADD" || action == "SUPERSEDE" {
        state
            .runtime
            .embed_memory_record_async(record.id.clone(), record.content.clone());
    }

    Ok(Json(json!({
        "ok": true,
        "action": action,
        "record": record,
        "superseded_id": superseded_id,
        "similar_existing": similar_existing,
    })))
}

async fn forget_core_memory(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let Some(record) = state.runtime.memory().forget_memory(&id, None)? else {
        return Err(ApiError {
            status: StatusCode::NOT_FOUND,
            message: format!("memory record '{id}' not found"),
        });
    };
    Ok(Json(json!({
        "ok": true,
        "action": "FORGET",
        "record": record,
    })))
}

async fn memory_stats(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let stats = state.runtime.memory().stats()?;
    let embedder = state.runtime.memory_embedder();
    let reranker = state.runtime.memory_reranker();
    let distill_cfg = state.runtime.memory_distill_config();
    let last_maintenance = state.runtime.last_maintenance_report();
    Ok(Json(json!({
        "ok": true,
        "stats": stats,
        "embedder": {
            "enabled": embedder.is_enabled(),
            "model_key": embedder.model_key(),
            "cache_size": embedder.cache_len(),
        },
        "reranker": {
            "enabled": reranker.is_enabled(),
            "model": reranker.model(),
        },
        "distiller": distill_cfg,
        "last_maintenance": last_maintenance,
    })))
}

async fn run_memory_maintenance(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let report = state.runtime.run_endurance_maintenance().await?;
    Ok(Json(json!({
        "ok": true,
        "report": report,
    })))
}

async fn distill_memory_now(
    State(state): State<AppState>,
    Json(body): Json<DistillMemoryBody>,
) -> Result<Json<Value>, ApiError> {
    let session_id = body
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MAIN_SESSION_ID);
    let force = body.force.unwrap_or(true);
    let report = state
        .runtime
        .distill_session_memory(&body.agent_id, session_id, force)
        .await?;
    Ok(Json(json!({
        "ok": true,
        "report": report,
    })))
}

#[derive(Debug, Default, Deserialize)]
struct ConsolidateMemoryBody {
    #[serde(default)]
    use_llm: Option<bool>,
}

async fn consolidate_memory_now(
    State(state): State<AppState>,
    body: Option<Json<ConsolidateMemoryBody>>,
) -> Result<Json<Value>, ApiError> {
    let use_llm = body.and_then(|Json(b)| b.use_llm).unwrap_or(true);
    let report = state
        .runtime
        .run_sleep_time_consolidation(use_llm)
        .await?;
    Ok(Json(json!({
        "ok": true,
        "report": report,
    })))
}

async fn get_hot_memory(
    State(state): State<AppState>,
    Query(query): Query<HotMemoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let scope = MemoryScope::parse(&query.scope)?;
    let content = state.runtime.memory().read_hot(&scope)?;
    let path = state.runtime.memory().hot_file_path(&scope)?;
    Ok(Json(json!({
        "scope": scope.as_key(),
        "path": path.display().to_string(),
        "content": content,
    })))
}

async fn put_hot_memory(
    State(state): State<AppState>,
    Json(body): Json<PutHotMemoryBody>,
) -> Result<Json<Value>, ApiError> {
    let scope = MemoryScope::parse(&body.scope)?;
    let path = state
        .runtime
        .memory()
        .replace_hot_markdown(&scope, &body.content)?;
    Ok(Json(json!({
        "ok": true,
        "scope": scope.as_key(),
        "path": path.display().to_string(),
    })))
}

fn map_git_op_error(message: String) -> ApiError {
    let status = if message.starts_with("未找到") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_REQUEST
    };
    ApiError { status, message }
}

async fn list_worktrees(
    State(state): State<AppState>,
    Query(query): Query<WorktreesQuery>,
) -> Json<Value> {
    let agent_filter = query
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut worktrees = state.runtime.worktrees().list();
    if let Some(aid) = agent_filter {
        worktrees.retain(|w| w.agent_id == aid);
    }
    Json(json!({ "worktrees": worktrees }))
}

async fn get_worktree_diff(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (worktree, files) = state
        .runtime
        .worktrees()
        .diff_worktree(&id)
        .map_err(map_git_op_error)?;
    Ok(Json(json!({
        "worktree": worktree,
        "files": files,
    })))
}

async fn merge_worktree(
    State(state): State<AppState>,
    Extension(task_center): Extension<crate::tasks::TaskCenterService>,
    Path(id): Path<String>,
    body: Option<Json<WorktreeMergeBody>>,
) -> Result<Json<Value>, ApiError> {
    let squash = body.and_then(|Json(b)| b.squash).unwrap_or(true);
    if let Ok(Some(step)) = task_center.store().find_step_by_worktree(&id) {
        let merged = task_center
            .merge_task_worktree(&step.task_id, &id, squash)
            .map_err(map_git_op_error)?;
        return Ok(Json(json!({
            "ok": true,
            "result": merged.get("merge").cloned().unwrap_or_else(|| json!({})),
            "task": merged.get("task").cloned(),
        })));
    }
    let result = state
        .runtime
        .worktrees()
        .merge_into_main(&id, squash)
        .map_err(map_git_op_error)?;
    Ok(Json(json!({
        "ok": true,
        "result": result,
    })))
}

async fn discard_worktree(
    State(state): State<AppState>,
    Extension(task_center): Extension<crate::tasks::TaskCenterService>,
    Path(id): Path<String>,
    body: Option<Json<WorktreeDiscardBody>>,
) -> Result<Json<Value>, ApiError> {
    let force = body.map(|Json(b)| b.force).unwrap_or(false);
    if let Ok(Some(step)) = task_center.store().find_step_by_worktree(&id) {
        let discarded = task_center
            .discard_task_worktree(&step.task_id, &id, force, None, None)
            .map_err(map_git_op_error)?;
        return Ok(Json(json!({
            "ok": true,
            "result": discarded.get("discard").cloned().unwrap_or_else(|| json!({})),
            "task": discarded.get("task").cloned(),
        })));
    }
    let result = state
        .runtime
        .worktrees()
        .discard(&id, force)
        .map_err(map_git_op_error)?;
    Ok(Json(json!({
        "ok": true,
        "result": result,
    })))
}

async fn list_agent_checkpoints(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<SessionScopedQuery>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let session_id = normalize_session_id(query.session_id.as_deref(), &id);
    let checkpoints = state.runtime.list_checkpoints(&id, &session_id);
    let rewind_undo = state.runtime.rewind_undo_summary(&id, &session_id);
    Ok(Json(json!({
        "agent_id": id,
        "session_id": session_id,
        "checkpoints": checkpoints,
        "rewind_undo": rewind_undo,
    })))
}

async fn get_agent_checkpoint_diff(
    State(state): State<AppState>,
    Path((id, checkpoint_id)): Path<(String, String)>,
    Query(query): Query<SessionScopedQuery>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let session_id = normalize_session_id(query.session_id.as_deref(), &id);
    let (checkpoint, files) = state
        .runtime
        .diff_checkpoint(&id, &session_id, Some(&checkpoint_id))
        .map_err(map_git_op_error)?;
    Ok(Json(json!({
        "checkpoint": checkpoint,
        "files": files,
    })))
}

async fn rewind_agent_checkpoint(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<RewindBody>>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let session_id = normalize_session_id(req.session_id.as_deref(), &id);
    let report = state
        .runtime
        .rewind_to_checkpoint(
            &id,
            &session_id,
            req.checkpoint_id.as_deref(),
            req.rewind_conversation,
        )
        .await?;
    Ok(Json(json!({
        "ok": true,
        "report": report,
    })))
}

async fn undo_agent_rewind(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<SessionScopedQuery>>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let session_id = normalize_session_id(req.session_id.as_deref(), &id);
    let report = state.runtime.undo_last_rewind(&id, &session_id)?;
    Ok(Json(json!({
        "ok": true,
        "report": report,
    })))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::Request;
    use tempfile::tempdir;
    use tokio::sync::watch;
    use tower::util::ServiceExt;

    use crate::{
        capability::CapabilityRegistry,
        domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore, HUB_AGENT_ID},
        llm::{
            AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
            LlmError, LlmHub, LlmStreamEvent,
        },
        memory::MemoryStore,
        runtime::CompactPolicy,
    };

    use super::*;

    struct EchoLlm;

    #[async_trait]
    impl LlmClient for EchoLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let reply = format!("Hub received {} messages", req.messages.len());
            if let Some(tx) = events {
                let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
            }
            Ok(CompletionResponse {
                id: "echo".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: reply,
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn http_routes_bootstrap_hub_stream_sse_and_query_hot_and_cold_stores() {
        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));

        let llm = LlmHub::new(
            Arc::new(
                ApiLlmClient::new(
                    Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                    "mock",
                )
                .unwrap(),
            ),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(EchoLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );
        let app = router(AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root: dir.path().to_path_buf(),
            bus: AttentionBus::in_memory().unwrap(),
            devices: DeviceHub::in_memory().unwrap(),
            shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
            config: ConfigStore::in_memory().unwrap(),
        });

        // 1. Cold start has ONLY intelligence-hub.
        let resp = app
            .clone()
            .oneshot(Request::get("/api/agent").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["agents"].as_array().unwrap().len(), 1);
        assert_eq!(v["agents"][0]["id"], HUB_AGENT_ID);

        // 2. Chat via SSE.
        let resp = app
            .clone()
            .oneshot(
                Request::post("/api/agent/intelligence-hub/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"message":"你好智能中枢"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let sse_bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let sse_text = String::from_utf8_lossy(&sse_bytes);
        assert!(sse_text.contains("\"type\":\"turn_start\""));
        assert!(sse_text.contains("\"type\":\"done\""));

        // 3. Hub session health & capability packs endpoints work cleanly.
        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/hub/sessions")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let sess_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        // `inspect_sessions` now also reports the Hub's internal fixed-brain background
        // windows (brain-research / brain-dispatch / brain-action / brain-forge / brain-ops, bootstrap raced by design), so the
        // cold-start contract under test is: exactly ONE `main` session for intelligence-hub plus
        // only internal `background` windows — no other agents, no fork/compact sessions.
        let sessions_arr = sess_json["sessions"].as_array().unwrap();
        let main_sessions: Vec<&Value> = sessions_arr
            .iter()
            .filter(|s| s["agent_id"].as_str() == Some("intelligence-hub"))
            .filter(|s| s["session_id"].as_str() == Some("main"))
            .collect();
        assert_eq!(main_sessions.len(), 1);
        for unexpected in ["fork", "compact", "review"] {
            assert!(
                sessions_arr
                    .iter()
                    .all(|s| s["kind"].as_str() != Some(unexpected)),
                "cold start must not surface {unexpected} sessions: {sess_json}"
            );
        }
        assert!(
            sessions_arr
                .iter()
                .all(|s| s["agent_id"].as_str() == Some("intelligence-hub")),
            "cold start must only surface intelligence-hub sessions: {sess_json}"
        );
        assert!(
            main_sessions[0]["budget"]["total_tokens"]
                .as_u64()
                .unwrap()
                > 0
        );

        // 4. Hot memory PUT + FTS5 recall GET + live context budget inspection.
        let resp = app
            .clone()
            .oneshot(
                Request::put("/api/memories/hot")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "scope": "agent:intelligence-hub",
                            "content": "## Facts & Decisions\n- 默认后端端口 8000\n"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(
                Request::get(
                    "/api/agent/intelligence-hub/sessions/main/context?include_messages=true",
                )
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let ctx_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(ctx_json["budget"]["hot_memory_tokens"].as_u64().unwrap() > 0);
        assert!(ctx_json["budget"]["tools_tokens"].as_u64().unwrap() > 0);
        assert!(ctx_json["system_prompt"]
            .as_str()
            .unwrap()
            .contains("默认后端端口 8000"));
        assert!(!ctx_json["messages"].as_array().unwrap().is_empty());

        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/memories/recall?q=8000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let rec_body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let rec_json: Value = serde_json::from_slice(&rec_body).unwrap();
        assert_eq!(rec_json["records"].as_array().unwrap().len(), 1);

        // 4b. Core Memory native HTTP CRUD (`POST /api/memories` add + supersede, `DELETE /api/memories/{id}`).
        let resp = app
            .clone()
            .oneshot(
                Request::post("/api/memories")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "scope": "agent:intelligence-hub",
                            "kind": "fact",
                            "tier": "hot",
                            "pinned": true,
                            "content": "API_CORE_MEM_V1"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let v1_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(v1_json["action"], "ADD");
        let v1_id = v1_json["record"]["id"].as_str().unwrap().to_owned();

        let resp = app
            .clone()
            .oneshot(
                Request::post("/api/memories")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "scope": "agent:intelligence-hub",
                            "kind": "fact",
                            "tier": "hot",
                            "supersede_id": v1_id,
                            "content": "API_CORE_MEM_V2"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let v2_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(v2_json["action"], "SUPERSEDE");
        let v2_id = v2_json["record"]["id"].as_str().unwrap().to_owned();

        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/memories/recall?q=API_CORE_MEM&include_historical=true")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let hist_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(hist_json["records"].as_array().unwrap().len(), 2);

        let resp = app
            .clone()
            .oneshot(
                Request::delete(format!("/api/memories/{v2_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let del_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(del_json["action"], "FORGET");

        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/memories/recall?q=API_CORE_MEM_V2")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let after_forget_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(after_forget_json["records"].as_array().unwrap().is_empty());

        // 4c. Conflict/similarity hints on overlapping `POST /api/memories`, plus `/stats` and `/maintenance`.
        let resp = app
            .clone()
            .oneshot(
                Request::post("/api/memories")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "scope": "agent:intelligence-hub",
                            "kind": "fact",
                            "tier": "hot",
                            "content": "gateway HTTP service listens on port 3000 in staging"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(
                Request::post("/api/memories")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "scope": "agent:intelligence-hub",
                            "kind": "fact",
                            "tier": "hot",
                            "content": "gateway HTTP service now listens on port 8080 in staging"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let conflict_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(
            !conflict_json["similar_existing"]
                .as_array()
                .unwrap()
                .is_empty(),
            "expected similar_existing hint: {conflict_json}"
        );

        let resp = app
            .clone()
            .oneshot(
                Request::post("/api/memories/maintenance")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let maint_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(maint_json["ok"], true);
        assert!(maint_json["report"]["memory"]["wal_checkpointed"]
            .as_bool()
            .unwrap());

        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/memories/stats")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let stats_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(stats_json["ok"], true);
        assert!(stats_json["stats"]["active_hot"].as_u64().unwrap() >= 2);
        assert!(stats_json["last_maintenance"]["ran_at"].is_string());

        // 5. Cold chat_history FTS5 search.
        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/history/search?q=%E6%99%BA%E8%83%BD%E4%B8%AD%E6%9E%A2")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let hist_body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let hist_json: Value = serde_json::from_slice(&hist_body).unwrap();
        assert_eq!(hist_json["results"].as_array().unwrap().len(), 1);

        // 6. Mounted `http::llm` provider CRUD masks `api_key` on GET.
        let resp = app
            .clone()
            .oneshot(
                Request::post("/api/llm/providers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": "demo-p",
                            "vendor": "openai",
                            "base_url": "https://api.example.com/v1",
                            "api_key": "sk-never-leak-this",
                            "default_protocol": "openai_responses",
                            "enabled": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/llm/providers")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let p_body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let p_text = String::from_utf8_lossy(&p_body);
        assert!(!p_text.contains("sk-never-leak-this"));
        assert!(p_text.contains("\"has_api_key\":true"));

        // 7. `/api/agent/{id}/forks` and `/api/events` SSE bus endpoints are mounted and functional.
        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/agent/intelligence-hub/forks")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let forks_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(forks_json["forks"].is_array());

        let ev_resp = app
            .clone()
            .oneshot(
                Request::get("/api/events?agent_id=intelligence-hub&session_id=main")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ev_resp.status(), StatusCode::OK);
        let ct = ev_resp
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(ct.contains("text/event-stream"));

        // Verify live SSE stream actually delivers a broadcast event frame when a new turn fires.
        let mut ev_body = ev_resp.into_body().into_data_stream();
        let chat_app = app.clone();
        tokio::spawn(async move {
            let _ = chat_app
                .oneshot(
                    Request::post("/api/agent/intelligence-hub/chat")
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"message":"ping sse bus"}"#))
                        .unwrap(),
                )
                .await;
        });
        let first_chunk = tokio::time::timeout(std::time::Duration::from_secs(2), ev_body.next())
            .await
            .expect("should receive SSE frame on /api/events")
            .expect("stream should yield a frame")
            .expect("frame should be ok");
        let first_text = String::from_utf8_lossy(&first_chunk);
        assert!(first_text.contains("\"agent_id\":\"intelligence-hub\""));

        // 8. TriggerMode update (`PUT /api/agent/{id}/trigger`) and Schedule CRUD routes.
        let resp = app
            .clone()
            .oneshot(
                Request::put("/api/agent/intelligence-hub/trigger")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"trigger":"proactive_pulse"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let trig_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(trig_json["agent"]["trigger"], "proactive_pulse");

        let resp = app
            .clone()
            .oneshot(
                Request::post("/api/schedules")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "agent_id": "intelligence-hub",
                            "content": "十分钟后复查部署状态",
                            "delay": { "amount": 10, "unit": "minute" },
                            "target": "main"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let sched_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        let sched_id = sched_json["schedule"]["id"].as_str().unwrap().to_owned();
        assert_eq!(sched_json["schedule"]["status"], "active");

        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/agent/intelligence-hub/schedules")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let list_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(list_json["schedules"].as_array().unwrap().len(), 1);

        let resp = app
            .clone()
            .oneshot(
                Request::delete(format!("/api/schedules/{sched_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let del_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(del_json["schedule"]["status"], "cancelled");

        // 9. Meta-capability inspection routes + workbench models/files + protected hub retirement guard.
        for path in [
            "/api/capabilities/blueprints",
            "/api/capabilities/mcp",
            "/api/hub/direct-links",
            "/api/agent/models",
            "/api/files?path=",
        ] {
            let resp = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "GET {path} failed");
        }

        // Verify workspace file traversal is strictly blocked.
        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/files/preview?path=../../etc/passwd")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        let resp = app
            .clone()
            .oneshot(
                Request::delete("/api/agent/intelligence-hub")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);

        // 10. HTTP MCP Bridge thin adapter (`POST /api/mcp/intelligence-hub`) delegates cleanly to core.
        runtime.configure_mcp_bridge("http://127.0.0.1:8100", "http-bridge-secret");
        let unauth_mcp = app
            .clone()
            .oneshot(
                Request::post("/api/mcp/intelligence-hub")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer wrong")
                    .body(Body::from(
                        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth_mcp.status(), StatusCode::UNAUTHORIZED);

        let ok_mcp = app
            .clone()
            .oneshot(
                Request::post("/api/mcp/intelligence-hub")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer http-bridge-secret")
                    .body(Body::from(
                        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_mcp.status(), StatusCode::OK);
        let mcp_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(ok_mcp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        // `tools/list` stays short (`memory_recall`, `memory_write`, `schedule`, `mcp_call`);
        // hub control tools (`hub_overview`, `agent_foundry`, ...) are disclosed via `mcp_call(list_host)`.
        let advertised_names: Vec<&str> = mcp_json["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(
            advertised_names,
            vec!["memory_recall", "memory_write", "schedule", "mcp_call"],
            "MCP tools/list must advertise the compact catalog: {mcp_json}"
        );
        let host_catalog = app
            .clone()
            .oneshot(
                Request::post("/api/mcp/intelligence-hub")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer http-bridge-secret")
                    .body(Body::from(
                        json!({
                            "jsonrpc": "2.0",
                            "id": 3,
                            "method": "tools/call",
                            "params": { "name": "mcp_call", "arguments": { "action": "list_host" } }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(host_catalog.status(), StatusCode::OK);
        let host_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(host_catalog.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        let host_text = host_json["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("");
        assert!(
            host_text.contains("hub_overview") && host_text.contains("agent_foundry"),
            "mcp_call(list_host) must disclose hub control tools: {host_text}"
        );

        // 11. Structured session Trace timeline & sanitized Replay bundle endpoints.
        let trace_resp = app
            .clone()
            .oneshot(
                Request::get("/api/agent/intelligence-hub/sessions/main/trace?limit=50")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(trace_resp.status(), StatusCode::OK);
        let trace_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(trace_resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(trace_json["summary"]["turn_count"].as_u64().unwrap_or(0) >= 1);
        assert!(!trace_json["spans"].as_array().unwrap().is_empty());

        let replay_resp = app
            .clone()
            .oneshot(
                Request::post("/api/agent/intelligence-hub/sessions/main/export-replay")
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(replay_resp.status(), StatusCode::OK);
        let replay_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(replay_resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(replay_json["schema_version"], 1);
        assert!(replay_json["suggested_grader"]["require_zero_leak"]
            .as_bool()
            .unwrap());

        // 12. /health env field, /api/system/trace-diagnose, and create_agent system_prompt persistence.
        let health_resp = app
            .clone()
            .oneshot(Request::get("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(health_resp.status(), StatusCode::OK);
        let health_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(health_resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(health_json["env"].as_str().is_some());

        let diag_resp = app
            .clone()
            .oneshot(
                Request::get("/api/system/trace-diagnose?days=7&limit=10")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(diag_resp.status(), StatusCode::OK);
        let diag_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(diag_resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(diag_json["ok"], true);
        assert!(diag_json["diagnose"]["total_turns"].as_u64().unwrap_or(0) >= 1);

        let create_resp = app
            .clone()
            .oneshot(
                Request::post("/api/agent")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": "prompted-agent",
                            "name": "Prompted",
                            "collab_peers": ["intelligence-hub", "prompted-agent", " intelligence-hub "],
                            "system_prompt": "Always verify before promote."
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_resp.status(), StatusCode::OK);
        let created_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(create_resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            created_json["agent"]["system_prompt"].as_str(),
            Some("Always verify before promote.")
        );
        assert_eq!(
            created_json["agent"]["collab_peers"],
            json!(["intelligence-hub"])
        );

        let empow_resp = app
            .clone()
            .oneshot(
                Request::post("/api/agent/prompted-agent/empowerment")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "collab_peers": ["peer-a", "prompted-agent"],
                            "system_prompt": "Updated mentor prompt"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(empow_resp.status(), StatusCode::OK);
        let empow_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(empow_resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(empow_json["agent"]["collab_peers"], json!(["peer-a"]));
        assert_eq!(
            empow_json["agent"]["system_prompt"].as_str(),
            Some("Updated mentor prompt")
        );
    }

    async fn oneshot_json(app: &Router, req: Request<Body>) -> Value {
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn runtime_drain_endpoint_toggles_draining_and_reflects_in_status() {
        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(
                ApiLlmClient::new(
                    Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                    "mock",
                )
                .unwrap(),
            ),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(EchoLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );
        let app = router(AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus: AttentionBus::in_memory().unwrap(),
            devices: DeviceHub::in_memory().unwrap(),
            shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
            config: ConfigStore::in_memory().unwrap(),
        });

        let initial = oneshot_json(
            &app,
            Request::get("/api/runtime/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(initial["ok"], true);
        assert_eq!(initial["status"]["draining"], false);

        let drained = oneshot_json(
            &app,
            Request::post("/api/runtime/drain")
                .header("content-type", "application/json")
                .body(Body::from(json!({"draining": true}).to_string()))
                .unwrap(),
        )
        .await;
        assert_eq!(drained["ok"], true);
        assert_eq!(drained["status"]["draining"], true);

        let status_after_drain = oneshot_json(
            &app,
            Request::get("/api/runtime/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status_after_drain["status"]["draining"], true);

        let resumed = oneshot_json(
            &app,
            Request::post("/api/runtime/drain")
                .header("content-type", "application/json")
                .body(Body::from(json!({"draining": false}).to_string()))
                .unwrap(),
        )
        .await;
        assert_eq!(resumed["ok"], true);
        assert_eq!(resumed["status"]["draining"], false);

        let status_after_resume = oneshot_json(
            &app,
            Request::get("/api/runtime/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status_after_resume["status"]["draining"], false);
    }

    #[tokio::test]
    async fn agent_empowerment_sets_lists_gets_and_clears_nickname() {
        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(
                ApiLlmClient::new(
                    Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                    "mock",
                )
                .unwrap(),
            ),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(EchoLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );
        let app = router(AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus: AttentionBus::in_memory().unwrap(),
            devices: DeviceHub::in_memory().unwrap(),
            shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
            config: ConfigStore::in_memory().unwrap(),
        });

        let updated = oneshot_json(
            &app,
            Request::post("/api/agent/intelligence-hub/empowerment")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "nickname": "  阿墨\n总管  " }).to_string(),
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(updated["ok"], true);
        assert_eq!(updated["agent"]["name"], "智能中枢");
        assert_eq!(updated["agent"]["nickname"], "阿墨 总管");

        let listed = oneshot_json(
            &app,
            Request::get("/api/agent").body(Body::empty()).unwrap(),
        )
        .await;
        let hub_listed = listed["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == "intelligence-hub")
            .unwrap();
        assert_eq!(hub_listed["nickname"], "阿墨 总管");

        let fetched = oneshot_json(
            &app,
            Request::get("/api/agent/intelligence-hub")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(fetched["agent"]["nickname"], "阿墨 总管");

        // Omitting `nickname` during unrelated empowerment updates preserves it.
        let ws_only = oneshot_json(
            &app,
            Request::post("/api/agent/intelligence-hub/empowerment")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "description": "updated desc" }).to_string(),
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(ws_only["agent"]["nickname"], "阿墨 总管");

        // Sending empty string clears `nickname` cleanly back to absent/null while keeping `name`.
        let cleared = oneshot_json(
            &app,
            Request::post("/api/agent/intelligence-hub/empowerment")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "nickname": "   " }).to_string()))
                .unwrap(),
        )
        .await;
        assert_eq!(cleared["ok"], true);
        assert_eq!(cleared["agent"]["name"], "智能中枢");
        assert!(cleared["agent"].get("nickname").is_none());
    }

    #[tokio::test]
    async fn agent_avatar_upload_serve_and_reset_roundtrip() {
        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(
                ApiLlmClient::new(
                    Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                    "mock",
                )
                .unwrap(),
            ),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(EchoLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );
        let app = router(AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus: AttentionBus::in_memory().unwrap(),
            devices: DeviceHub::in_memory().unwrap(),
            shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
            config: ConfigStore::in_memory().unwrap(),
        });
        // 1x1 transparent PNG
        let png_bytes: Vec<u8> = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];

        // Reject non-image SVG/HTML payload
        let bad_resp = app
            .clone()
            .oneshot(
                Request::post("/api/agent/intelligence-hub/avatar")
                    .header("content-type", "image/svg+xml")
                    .body(Body::from("<svg></svg>"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        // Upload valid PNG
        let uploaded = oneshot_json(
            &app,
            Request::post("/api/agent/intelligence-hub/avatar")
                .header("content-type", "image/png")
                .body(Body::from(png_bytes.clone()))
                .unwrap(),
        )
        .await;
        assert_eq!(uploaded["ok"], true);
        let url = uploaded["avatar_url"].as_str().unwrap().to_owned();
        assert!(url.starts_with("/api/agent/intelligence-hub/avatar?v="));
        assert_eq!(uploaded["agent"]["avatar_url"], url);

        // Serve uploaded image
        let img_resp = app
            .clone()
            .oneshot(Request::get(&url).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(img_resp.status(), StatusCode::OK);
        assert_eq!(
            img_resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        let served = axum::body::to_bytes(img_resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(served.as_ref(), png_bytes.as_slice());

        // Listed & fetched agent both expose avatar_url
        let listed = oneshot_json(
            &app,
            Request::get("/api/agent").body(Body::empty()).unwrap(),
        )
        .await;
        let hub_listed = listed["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == "intelligence-hub")
            .unwrap();
        assert_eq!(hub_listed["avatar_url"], url);

        // Delete resets to default
        let deleted = oneshot_json(
            &app,
            Request::delete("/api/agent/intelligence-hub/avatar")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(deleted["ok"], true);
        assert!(deleted["avatar_url"].is_null());
        assert!(deleted["agent"].get("avatar_url").is_none());

        let missing = app
            .clone()
            .oneshot(
                Request::get("/api/agent/intelligence-hub/avatar")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn http_hub_five_brains_directive_bus_routes_and_consumer_main_tools() {
        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));

        let llm = LlmHub::new(
            Arc::new(
                ApiLlmClient::new(
                    Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                    "mock",
                )
                .unwrap(),
            ),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(EchoLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        )
        .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
        let shared_db = crate::domain::open_shared_in_memory().unwrap();
        let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
        runtime.register_tool_provider(bus.tool_provider());

        let app = router(AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root: dir.path().to_path_buf(),
            bus,
            devices: DeviceHub::in_memory().unwrap(),
            shared_db,
            config: ConfigStore::in_memory().unwrap(),
        });

        // Wait briefly for fixed brain bootstrap task.
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        // 1. Single-Brain v5 ConsumerApp Hub Front Desk exposes ONLY the 7 ultra-thin reception tools.
        let ctx = oneshot_json(
            &app,
            Request::get("/api/agent/intelligence-hub/sessions/main/context")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let mut tool_names: Vec<String> = ctx["tool_names"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
            .collect();
        tool_names.sort();
        assert_eq!(
            tool_names,
            vec![
                "ask_choice",
                "decision_resolve",
                "dispatch_work",
                "hub_briefing",
                "hub_companion",
                "memory_recall",
                "shared_memory",
            ]
        );

        // 2. GET /api/hub/brains surfaces `brain-ops` plus fork/shared-memory observability fields.
        let brains_resp = oneshot_json(
            &app,
            Request::get("/api/hub/brains").body(Body::empty()).unwrap(),
        )
        .await;
        let brain_ids: Vec<&str> = brains_resp["brains"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|b| b["session_id"].as_str())
            .collect();
        assert_eq!(brain_ids, vec!["brain-ops"]);
        assert!(brains_resp["forks"].is_array());
        assert!(brains_resp["recent_merges"].is_array());
        assert!(brains_resp["shared_facts"].is_array());
        assert!(brains_resp["unconsolidated_merges"].is_number());

        // 3. POST /api/hub/directives creates queued directive; GET lists it; cancel marks cancelled.
        let created_resp = app
            .clone()
            .oneshot(
                Request::post("/api/hub/directives")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "target_brain": "brain-ops",
                            "title": "调研路由模块",
                            "goal": "只读核查入口",
                            "priority": 80
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(created_resp.status(), StatusCode::CREATED);
        let created: Value = serde_json::from_slice(
            &axum::body::to_bytes(created_resp.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(created["ok"], true);
        let dir_id = created["directive"]["id"].as_str().unwrap().to_owned();
        assert_eq!(created["directive"]["target_brain"], "brain-ops");

        let listed = oneshot_json(
            &app,
            Request::get("/api/hub/directives?brain=brain-ops")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert!(listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"].as_str() == Some(&dir_id)));

        let cancelled = oneshot_json(
            &app,
            Request::post(&format!("/api/hub/directives/{dir_id}/cancel"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"reason": "test stop"}).to_string()))
                .unwrap(),
        )
        .await;
        assert_eq!(cancelled["ok"], true);

        let stopped = oneshot_json(
            &app,
            Request::post("/api/hub/brains/brain-ops/stop")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(stopped["ok"], true);
        assert_eq!(stopped["brain_id"], "brain-ops");

        let stopped_fork = oneshot_json(
            &app,
            Request::post("/api/hub/brains/fork-test/stop")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(stopped_fork["ok"], true);
        assert_eq!(stopped_fork["kind"], "fork");
        assert_eq!(stopped_fork["brain_id"], "fork-test");

        let inbox = oneshot_json(
            &app,
            Request::get("/api/hub/inbox").body(Body::empty()).unwrap(),
        )
        .await;
        assert!(inbox["items"].is_array());
    }

    #[tokio::test]
    async fn hub_directive_bus_runs_dispatch_report_and_coalesces_main_digest_end_to_end() {
        use tokio::sync::Notify;

        struct BrainBusLlm {
            digest_done: Arc<Notify>,
        }

        #[async_trait]
        impl LlmClient for BrainBusLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                let sid = req.window_id.clone().unwrap_or_default();
                let last = req.messages.last().unwrap();

                if sid == "main" && last.content.contains("[事件 · 执行脑回报汇总]") {
                    assert!(last.content.contains("已完成调研：路由入口正常"));
                    self.digest_done.notify_one();
                    return Ok(CompletionResponse {
                        id: "main-digested".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "调研结果回来了：路由入口一切正常。".into(),
                        ..Default::default()
                    });
                }

                if sid == "brain-ops" && req.messages.iter().any(|m| m.content.contains("核查路由入口"))
                {
                    if last.role == crate::llm::MessageRole::Tool {
                        return Ok(CompletionResponse {
                            id: "ops-done".into(),
                            model: req.model,
                            provider_id: "mock".into(),
                            content: "已向主脑提交结构化汇报。".into(),
                            ..Default::default()
                        });
                    }
                    return Ok(CompletionResponse {
                        id: "ops-report".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![crate::llm::ToolCall {
                            id: "tc-report".into(),
                            name: "directive_report".into(),
                            arguments: json!({
                                "status": "done",
                                "summary": "已完成调研：路由入口正常",
                                "artifacts": ["src/http/mod.rs"],
                                "urgent": true
                            }),
                        }],
                        ..Default::default()
                    });
                }

                Ok(CompletionResponse {
                    id: "direct-brain".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "直接与执行脑对话完成。".into(),
                    ..Default::default()
                })
            }
        }

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));

        let llm = LlmHub::new(
            Arc::new(
                ApiLlmClient::new(
                    Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                    "mock",
                )
                .unwrap(),
            ),
            AcpRuntime::default(),
        );
        let digest_done = Arc::new(Notify::new());
        let runtime = Runtime::with_custom_client(
            Arc::new(BrainBusLlm {
                digest_done: digest_done.clone(),
            }),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        )
        .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
        let shared_db = crate::domain::open_shared_in_memory().unwrap();
        let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
        runtime.register_tool_provider(bus.tool_provider());

        let app = router(AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root: dir.path().to_path_buf(),
            bus,
            devices: DeviceHub::in_memory().unwrap(),
            shared_db,
            config: ConfigStore::in_memory().unwrap(),
        });

        // 1. User directly chats in brain-ops first -> silent UserBrainChat event recorded without interrupting main.
        runtime
            .sessions()
            .load_or_create_hub_mind(HUB_AGENT_ID, crate::domain::BRAIN_OPS_SESSION_ID)
            .await
            .unwrap();
        runtime
            .run_turn(
                crate::runtime::TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: crate::domain::BRAIN_OPS_SESSION_ID.into(),
                    message: "在运维脑里直接问一句".into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let silent_inbox = oneshot_json(
            &app,
            Request::get("/api/hub/inbox?include_silent=true")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert!(silent_inbox["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "user_brain_chat" && e["severity"] == "silent"));

        // 2. Directive dispatched via POST /api/hub/directives -> bus runs brain-ops ->
        //    brain-ops calls directive_report -> main coalesces & digests report!
        let created_resp = app
            .clone()
            .oneshot(
                Request::post("/api/hub/directives")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "target_brain": "brain-ops",
                            "title": "核查路由入口",
                            "goal": "确认路由逻辑正常",
                            "priority": 80,
                            "source": "main"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(created_resp.status(), StatusCode::CREATED);

        tokio::time::timeout(std::time::Duration::from_secs(5), digest_done.notified())
            .await
            .expect("main must digest execution brain report");
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;

        let dirs = oneshot_json(
            &app,
            Request::get("/api/hub/directives?brain=brain-ops")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(dirs["items"][0]["status"], "done");
        assert_eq!(dirs["items"][0]["result_summary"], "已完成调研：路由入口正常");

        let main_sess = runtime.sessions().get(HUB_AGENT_ID, "main").await.unwrap();
        assert!(main_sess
            .entries
            .iter()
            .any(|e| e.content.contains("调研结果回来了：路由入口一切正常。")));
    }

    #[test]
    fn single_brain_v5_front_desk_router_classifies_fast_vs_single_brain_p0() {
        assert_eq!(
            classify_hub_front_desk_route("现在几点了？", false),
            HubChatRoute::FrontDeskFast
        );
        assert_eq!(
            classify_hub_front_desk_route("你好", false),
            HubChatRoute::FrontDeskFast
        );
        assert_eq!(
            classify_hub_front_desk_route("帮我做一次完整的本机运行状态体检（服务端口、GPU、Mesh、内存负载）", false),
            HubChatRoute::FrontDeskFast
        );
        assert_eq!(
            classify_hub_front_desk_route("看下 astmora 运行情况", false),
            HubChatRoute::FrontDeskFast
        );
        assert_eq!(
            classify_hub_front_desk_route("审计 gatekeeper.rs 的抢占逻辑", false),
            HubChatRoute::SingleBrainP0
        );
        assert_eq!(
            classify_hub_front_desk_route("记住核心代号是 AST-V5", false),
            HubChatRoute::SingleBrainP0
        );
        assert_eq!(
            classify_hub_front_desk_route("核心代号是什么？", false),
            HubChatRoute::SingleBrainP0
        );
        assert_eq!(
            classify_hub_front_desk_route("记一下，我们下周把 Redis 缓存 TTL 统一改成 45 秒，确认收到即可。", false),
            HubChatRoute::SingleBrainP0
        );
        assert_eq!(
            classify_hub_front_desk_route("收到", false),
            HubChatRoute::FrontDeskFast
        );
        assert_eq!(
            classify_hub_front_desk_route("你好", true),
            HubChatRoute::SingleBrainP0
        );
    }

    #[tokio::test]
    async fn single_brain_v5_p0_passthrough_rewrites_sse_and_preserves_cross_tab_memory() {
        struct CrossTabEchoLlm;

        #[async_trait]
        impl LlmClient for CrossTabEchoLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                let sid = req.window_id.clone().unwrap_or_default();
                let saw_secret = req
                    .messages
                    .iter()
                    .any(|m| m.content.contains("SECRET-OMEGA-99"));
                let content = format!("window={sid};saw_secret={saw_secret}");
                Ok(CompletionResponse {
                    id: format!("resp-{sid}"),
                    model: req.model,
                    provider_id: "mock".into(),
                    content,
                    ..Default::default()
                })
            }
        }

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        sessions
            .load_or_create_main(crate::domain::HUB_AGENT_ID)
            .await
            .unwrap();
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(
                ApiLlmClient::new(
                    Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                    "mock",
                )
                .unwrap(),
            ),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(CrossTabEchoLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        )
        .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
        let shared_db = crate::domain::open_shared_in_memory().unwrap();
        let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
        let app = router(AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root: dir.path().to_path_buf(),
            bus,
            devices: DeviceHub::in_memory().unwrap(),
            shared_db,
            config: ConfigStore::in_memory().unwrap(),
        });

        // Turn 1 sent to `chat-tab-a`: deep message routes via 0-Token P0 to `brain-ops`,
        // rewrites streamed SSE `session_id` back to `chat-tab-a`, and mirrors history.
        let r1 = app
            .clone()
            .oneshot(
                Request::post("/api/agent/intelligence-hub/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "session_id": "chat-tab-a",
                            "message": "记住我们的项目代号是 SECRET-OMEGA-99"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        let body1 = String::from_utf8(
            axum::body::to_bytes(r1.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            body1.contains("\"session_id\":\"chat-tab-a\""),
            "SSE stream must rewrite session_id to caller tab: {body1}"
        );
        assert!(
            body1.contains("window=brain-ops;saw_secret=true"),
            "P0 passthrough must execute inside Single True Brain `brain-ops`: {body1}"
        );

        // Turn 2 sent to a COMPLETELY DIFFERENT tab `chat-tab-b`: immediately sees Turn 1
        // inside `brain-ops`!
        let r2 = app
            .clone()
            .oneshot(
                Request::post("/api/agent/intelligence-hub/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "session_id": "chat-tab-b",
                            "message": "核心代号是什么？"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        let body2 = String::from_utf8(
            axum::body::to_bytes(r2.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            body2.contains("\"session_id\":\"chat-tab-b\""),
            "SSE stream must rewrite session_id to tab B: {body2}"
        );
        assert!(
            body2.contains("window=brain-ops;saw_secret=true"),
            "Tab B MUST remember secret told in Tab A via Single True Brain: {body2}"
        );

        // Verify tab history mirroring persisted clean (User, Assistant) into BOTH tabs.
        let tab_a = runtime
            .sessions()
            .get(crate::domain::HUB_AGENT_ID, "chat-tab-a")
            .await
            .unwrap();
        assert_eq!(tab_a.entries.len(), 2);
        assert!(tab_a.entries[0].content.contains("SECRET-OMEGA-99"));
        assert!(tab_a.entries[1].content.contains("window=brain-ops"));
        assert!(
            body1.contains(&format!("\"assistant_seq\":{}", tab_a.entries[1].seq)),
            "SSE Done must carry mirrored tab A assistant_seq ({}), got: {body1}",
            tab_a.entries[1].seq
        );

        let tab_b = runtime
            .sessions()
            .get(crate::domain::HUB_AGENT_ID, "chat-tab-b")
            .await
            .unwrap();
        assert_eq!(tab_b.entries.len(), 2);
        assert!(tab_b.entries[1].content.contains("saw_secret=true"));
        assert!(
            body2.contains(&format!("\"assistant_seq\":{}", tab_b.entries[1].seq)),
            "SSE Done must carry mirrored tab B assistant_seq ({}), got: {body2}",
            tab_b.entries[1].seq
        );
    }

    #[tokio::test]
    async fn single_brain_v52_concurrent_multi_window_auto_forks_and_squash_merges_without_blocking() {
        use tokio::sync::Notify;

        struct ConcurrentBranchLlm {
            tab_a_entered: Arc<Notify>,
            release_tab_a: Arc<Notify>,
        }

        #[async_trait]
        impl LlmClient for ConcurrentBranchLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                let sid = req.window_id.clone().unwrap_or_default();
                let last_user = req
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == crate::llm::MessageRole::User)
                    .map(|m| m.content.clone())
                    .unwrap_or_default();
                if last_user.contains("SLOW_TAB_A_AUDIT") {
                    self.tab_a_entered.notify_one();
                    self.release_tab_a.notified().await;
                    return Ok(CompletionResponse {
                        id: "resp-a".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: format!("A_DONE;window={sid};fact=ALPHA_91"),
                        ..Default::default()
                    });
                }
                if last_user.contains("PARALLEL_TAB_B_TASK") {
                    return Ok(CompletionResponse {
                        id: "resp-b".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: format!("B_DONE;window={sid};fact=BETA_42"),
                        ..Default::default()
                    });
                }
                let saw_alpha = req.messages.iter().any(|m| m.content.contains("ALPHA_91"));
                let saw_beta = req.messages.iter().any(|m| m.content.contains("BETA_42"));
                Ok(CompletionResponse {
                    id: "resp-c".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("C_DONE;window={sid};saw_alpha={saw_alpha};saw_beta={saw_beta}"),
                    ..Default::default()
                })
            }
        }

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        sessions
            .load_or_create_main(crate::domain::HUB_AGENT_ID)
            .await
            .unwrap();
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(
                ApiLlmClient::new(
                    Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                    "mock",
                )
                .unwrap(),
            ),
            AcpRuntime::default(),
        );
        let tab_a_entered = Arc::new(Notify::new());
        let release_tab_a = Arc::new(Notify::new());
        let runtime = Runtime::with_custom_client(
            Arc::new(ConcurrentBranchLlm {
                tab_a_entered: tab_a_entered.clone(),
                release_tab_a: release_tab_a.clone(),
            }),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        )
        .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
        let shared_db = crate::domain::open_shared_in_memory().unwrap();
        let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
        let app = router(AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root: dir.path().to_path_buf(),
            bus,
            devices: DeviceHub::in_memory().unwrap(),
            shared_db,
            config: ConfigStore::in_memory().unwrap(),
        });

        // 1. Launch slow Tab A on `brain-ops` and wait until it is actively inside the LLM call.
        let app_a = app.clone();
        let handle_a = tokio::spawn(async move {
            let resp = app_a
                .oneshot(
                    Request::post("/api/agent/intelligence-hub/chat")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "session_id": "chat-concurrent-a",
                                "message": "排查代码 SLOW_TAB_A_AUDIT"
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            String::from_utf8(
                axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap()
        });

        tokio::time::timeout(std::time::Duration::from_secs(3), tab_a_entered.notified())
            .await
            .expect("Tab A must enter brain-ops");

        // 2. WHILE Tab A is blocked inside `brain-ops`, send Tab B simultaneously!
        //    Tab B MUST NOT block on Tab A — it must auto-fork `bg-live-*` and complete
        //    immediately BEFORE `release_tab_a` is ever triggered!
        let resp_b = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            app.clone().oneshot(
                Request::post("/api/agent/intelligence-hub/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "session_id": "chat-concurrent-b",
                            "message": "分析方案 PARALLEL_TAB_B_TASK"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            ),
        )
        .await
        .expect("Tab B request must not block on busy brain-ops")
        .unwrap();
        let body_b = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            axum::body::to_bytes(resp_b.into_body(), 1024 * 1024),
        )
        .await
        .expect("Tab B SSE stream must finish in parallel while Tab A is still running")
        .unwrap();
        let body_b_str = String::from_utf8(body_b.to_vec()).unwrap();
        assert!(
            body_b_str.contains("\"session_id\":\"chat-concurrent-b\""),
            "Tab B SSE must rewrite bg-live-* back to chat-concurrent-b: {body_b_str}"
        );
        assert!(
            body_b_str.contains("B_DONE;window=bg-live-"),
            "Tab B must execute on an auto-forked bg-live-* branch: {body_b_str}"
        );

        // 3. Now release Tab A and wait for Tab A + background Squash Merge to settle.
        release_tab_a.notify_one();
        let body_a_str = handle_a.await.unwrap();
        assert!(
            body_a_str.contains("A_DONE;window=brain-ops"),
            "Tab A must complete on primary brain-ops: {body_a_str}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;

        // 4. Turn 3 on a brand-new Tab C MUST see BOTH Tab A's result AND Tab B's Squash-Merged result!
        let resp_c = app
            .clone()
            .oneshot(
                Request::post("/api/agent/intelligence-hub/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "session_id": "chat-concurrent-c",
                            "message": "分析一下刚才两个窗口的结论"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let body_c_str = String::from_utf8(
            axum::body::to_bytes(resp_c.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            body_c_str.contains("C_DONE;window=brain-ops;saw_alpha=true;saw_beta=true"),
            "Tab C must inherit BOTH Tab A and Squash-Merged Tab B inside brain-ops: {body_c_str}"
        );

        // 5. Verify `shared_memory` recorded the live-branch Squash Merge audit entry.
        let merges = runtime
            .shared_memory()
            .list_merges(
                crate::domain::HUB_AGENT_ID,
                crate::domain::BRAIN_OPS_SESSION_ID,
                10,
            )
            .unwrap();
        assert!(
            merges
                .iter()
                .any(|m| m.role == "live_branch" && m.branch_session_id.starts_with("bg-live-")),
            "live-branch squash merge must be recorded in shared_memory: {merges:?}"
        );
    }

    #[tokio::test]
    async fn single_brain_v52_front_desk_fast_mirrors_into_brain_ops_for_zero_gap_continuity() {
        struct MirrorCheckLlm;

        #[async_trait]
        impl LlmClient for MirrorCheckLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                let sid = req.window_id.clone().unwrap_or_default();
                if sid != crate::domain::BRAIN_OPS_SESSION_ID {
                    return Ok(CompletionResponse {
                        id: "fd-resp".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "FRONT_DESK_BRIEFING: GPU_TEMP_47C".into(),
                        ..Default::default()
                    });
                }
                let saw_briefing = req
                    .messages
                    .iter()
                    .any(|m| m.content.contains("GPU_TEMP_47C"));
                Ok(CompletionResponse {
                    id: "brain-resp".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("BRAIN_FOLLOWUP;saw_briefing={saw_briefing}"),
                    ..Default::default()
                })
            }
        }

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        sessions
            .load_or_create_main(crate::domain::HUB_AGENT_ID)
            .await
            .unwrap();
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(
                ApiLlmClient::new(
                    Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                    "mock",
                )
                .unwrap(),
            ),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(MirrorCheckLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        )
        .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
        let shared_db = crate::domain::open_shared_in_memory().unwrap();
        let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
        let app = router(AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root: dir.path().to_path_buf(),
            bus,
            devices: DeviceHub::in_memory().unwrap(),
            shared_db,
            config: ConfigStore::in_memory().unwrap(),
        });

        // Turn 1: `FrontDeskFast` host-health check on `main`.
        let r1 = app
            .clone()
            .oneshot(
                Request::post("/api/agent/intelligence-hub/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "session_id": "main",
                            "message": "看下本机运行情况"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let b1 = String::from_utf8(
            axum::body::to_bytes(r1.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(b1.contains("FRONT_DESK_BRIEFING: GPU_TEMP_47C"));
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        // Turn 2: Follow-up on another tab -> routes to `brain-ops` and sees the mirrored briefing!
        let r2 = app
            .clone()
            .oneshot(
                Request::post("/api/agent/intelligence-hub/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "session_id": "chat-followup",
                            "message": "刚才体检里的 GPU 温度正常吗？"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let b2 = String::from_utf8(
            axum::body::to_bytes(r2.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            b2.contains("BRAIN_FOLLOWUP;saw_briefing=true"),
            "brain-ops must see mirrored FrontDeskFast briefing across tabs: {b2}"
        );
    }

    #[tokio::test]
    async fn universal_v6_specialist_single_brain_shares_memory_and_auto_forks_concurrently() {
        use tokio::sync::Notify;

        struct SpecialistBrainLlm {
            tab_a_entered: Arc<Notify>,
            release_tab_a: Arc<Notify>,
        }

        #[async_trait]
        impl LlmClient for SpecialistBrainLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                let sid = req.window_id.clone().unwrap_or_default();
                let last_user = req
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == crate::llm::MessageRole::User)
                    .map(|m| m.content.clone())
                    .unwrap_or_default();
                if last_user.contains("SPEC_SLOW_A") {
                    self.tab_a_entered.notify_one();
                    self.release_tab_a.notified().await;
                    return Ok(CompletionResponse {
                        id: "spec-a".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: format!("SPEC_A;window={sid};fact=SPEC_ALPHA"),
                        ..Default::default()
                    });
                }
                if last_user.contains("SPEC_FAST_B") {
                    return Ok(CompletionResponse {
                        id: "spec-b".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: format!("SPEC_B;window={sid};fact=SPEC_BETA"),
                        ..Default::default()
                    });
                }
                let saw_a = req.messages.iter().any(|m| m.content.contains("SPEC_ALPHA"));
                let saw_b = req.messages.iter().any(|m| m.content.contains("SPEC_BETA"));
                Ok(CompletionResponse {
                    id: "spec-c".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("SPEC_C;window={sid};saw_a={saw_a};saw_b={saw_b}"),
                    ..Default::default()
                })
            }
        }

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let mut spec = crate::domain::AgentConfig::default_hub();
        spec.id = "proj-alpha".into();
        spec.name = "Alpha 专家".into();
        spec.is_hub = false;
        spec.category = "engineering".into();
        agents.save(&spec).unwrap();
        let sessions = SessionStore::new(paths.clone());
        sessions.load_or_create_main("proj-alpha").await.unwrap();
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(
                ApiLlmClient::new(
                    Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                    "mock",
                )
                .unwrap(),
            ),
            AcpRuntime::default(),
        );
        let tab_a_entered = Arc::new(Notify::new());
        let release_tab_a = Arc::new(Notify::new());
        let runtime = Runtime::with_custom_client(
            Arc::new(SpecialistBrainLlm {
                tab_a_entered: tab_a_entered.clone(),
                release_tab_a: release_tab_a.clone(),
            }),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        )
        .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
        let shared_db = crate::domain::open_shared_in_memory().unwrap();
        let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
        let app = router(AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root: dir.path().to_path_buf(),
            bus,
            devices: DeviceHub::in_memory().unwrap(),
            shared_db,
            config: ConfigStore::in_memory().unwrap(),
        });

        // Specialist `brain-ops` has full direct execution tools (`write`, `bash`) and NO `brain_dispatch`.
        let ctx_spec = oneshot_json(
            &app,
            Request::get("/api/agent/proj-alpha/sessions/main/context")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let spec_tools: Vec<&str> = ctx_spec["tool_names"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(spec_tools.contains(&"write") && spec_tools.contains(&"bash"));
        assert!(!spec_tools.contains(&"brain_dispatch"));

        // Concurrent multi-window chat on specialist `proj-alpha`: Tab A occupies `brain-ops`,
        // Tab B auto-forks `bg-live-*` without blocking, then Tab C recalls BOTH!
        let app_a = app.clone();
        let h_a = tokio::spawn(async move {
            let resp = app_a
                .oneshot(
                    Request::post("/api/agent/proj-alpha/chat")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({"session_id": "main", "message": "SPEC_SLOW_A"}).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            String::from_utf8(
                axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap()
        });
        tokio::time::timeout(std::time::Duration::from_secs(3), tab_a_entered.notified())
            .await
            .expect("specialist Tab A must enter brain-ops");

        let resp_b = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            app.clone().oneshot(
                Request::post("/api/agent/proj-alpha/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"session_id": "chat-spec-b", "message": "SPEC_FAST_B"}).to_string(),
                    ))
                    .unwrap(),
            ),
        )
        .await
        .expect("specialist Tab B must not block")
        .unwrap();
        let b_str = String::from_utf8(
            axum::body::to_bytes(resp_b.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(b_str.contains("SPEC_B;window=bg-live-"), "{b_str}");
        assert!(b_str.contains("\"session_id\":\"chat-spec-b\""), "{b_str}");

        release_tab_a.notify_one();
        let a_str = h_a.await.unwrap();
        assert!(a_str.contains("SPEC_A;window=brain-ops"), "{a_str}");
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;

        let resp_c = app
            .clone()
            .oneshot(
                Request::post("/api/agent/proj-alpha/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"session_id": "chat-spec-c", "message": "summarize"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let c_str = String::from_utf8(
            axum::body::to_bytes(resp_c.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            c_str.contains("SPEC_C;window=brain-ops;saw_a=true;saw_b=true"),
            "specialist Tab C must see BOTH Tab A and Squash-Merged Tab B: {c_str}"
        );
    }

    #[tokio::test]
    async fn autonomy_pump_directive_bus_unification_dedup_and_silent_severity() {
        use crate::{
            autonomy::{jobs::EnqueueJobInput, AutonomyKernel},
            domain::BRAIN_OPS_SESSION_ID,
            hub_control::{
                CreateDirectiveInput, DirectiveStatus, HubControlService, MainEventSeverity,
            },
            library::LibraryEngine,
            plugins::PluginRegistry,
            wecom::WeComBridge,
        };

        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let shared_db = crate::domain::open_shared_in_memory().unwrap();
        let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
        let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
        let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let runtime = Runtime::with_custom_client(
            Arc::new(EchoLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        )
        .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
        let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
        let config = ConfigStore::in_memory().unwrap();
        let library_engine = LibraryEngine::open_with_llm(
            paths.data_dir().to_path_buf(),
            dir.path().to_path_buf(),
            runtime.memory().clone(),
            runtime.memory_embedder(),
            false,
            None,
        )
        .unwrap();
        let kernel = AutonomyKernel::open(
            shared_db.clone(),
            runtime.clone(),
            library_engine.state().experiences.clone(),
            bus.clone(),
            dir.path().to_path_buf(),
        )
        .unwrap();
        let wecom = WeComBridge::new(runtime.clone(), config.clone(), runtime.credentials().clone());
        let plugins = PluginRegistry::new(
            runtime.credentials().clone(),
            config.clone(),
            runtime.clone(),
            wecom,
        );
        let hub_control = HubControlService::new(
            shared_db,
            runtime,
            bus,
            config,
            plugins,
            dir.path().to_path_buf(),
            DeviceHub::in_memory().unwrap(),
        )
        .unwrap();
        kernel.attach_directive_dispatcher(hub_control.directive_dispatcher());

        // 1. Deduplicated autonomous dispatch skips duplicates while target_brain already holds an active directive.
        let d1 = hub_control
            .dispatch_autonomous_directive_if_idle(CreateDirectiveInput {
                target_brain: BRAIN_OPS_SESSION_ID.into(),
                title: "sensor check".into(),
                goal: "inspect anomaly".into(),
                source: Some("sensor_anomaly".into()),
                ..Default::default()
            })
            .unwrap()
            .expect("first idle autonomous dispatch must enqueue");
        let dup = hub_control
            .dispatch_autonomous_directive_if_idle(CreateDirectiveInput {
                target_brain: BRAIN_OPS_SESSION_ID.into(),
                title: "duplicate check".into(),
                goal: "duplicate".into(),
                source: Some("sensor_anomaly".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(dup.is_none(), "duplicate autonomous dispatch must be skipped");

        // 2. Severity semantics: Done on autonomous background source -> Silent; WaitingDecision -> Urgent; Failed -> Normal.
        let (_, ev_done) = hub_control
            .report_directive(
                BRAIN_OPS_SESSION_ID,
                Some(&d1.id),
                DirectiveStatus::Done,
                "circuit clean",
                vec![],
                false,
            )
            .unwrap();
        assert_eq!(ev_done.severity, MainEventSeverity::Silent);

        let d2 = hub_control
            .dispatch_autonomous_directive_if_idle(CreateDirectiveInput {
                target_brain: BRAIN_OPS_SESSION_ID.into(),
                title: "fail check".into(),
                goal: "fail loudly".into(),
                source: Some("autonomy_ops_heal".into()),
                ..Default::default()
            })
            .unwrap()
            .unwrap();
        let (_, ev_fail) = hub_control
            .report_directive(
                BRAIN_OPS_SESSION_ID,
                Some(&d2.id),
                DirectiveStatus::Failed,
                "probe crashed",
                vec![],
                false,
            )
            .unwrap();
        assert_eq!(ev_fail.severity, MainEventSeverity::Normal);

        let d3 = hub_control
            .dispatch_autonomous_directive_if_idle(CreateDirectiveInput {
                target_brain: BRAIN_OPS_SESSION_ID.into(),
                title: "escalate check".into(),
                goal: "needs boss".into(),
                source: Some("autonomy_ops_heal".into()),
                ..Default::default()
            })
            .unwrap()
            .unwrap();
        let (_, ev_wait) = hub_control
            .report_directive(
                BRAIN_OPS_SESSION_ID,
                Some(&d3.id),
                DirectiveStatus::WaitingDecision,
                "needs token",
                vec![],
                false,
            )
            .unwrap();
        assert_eq!(ev_wait.severity, MainEventSeverity::Urgent);
        // Cleanly close `d3` before exercising step 3 autonomous dispatch.
        hub_control
            .cancel_directive(&d3.id, "resolved in test")
            .unwrap();

        // 3. AutonomyKernel wakeups route through DirectiveBus for both suspended L2 self-heal & long_term promotion.
        let stuck = kernel
            .jobs()
            .enqueue(EnqueueJobInput {
                agent_id: "proj-a".into(),
                lane: Some("immediate".into()),
                title: "stuck job".into(),
                prompt: "fix it".into(),
                ..Default::default()
            })
            .unwrap();
        kernel
            .jobs()
            .mark_suspended(&stuck.job.id, "same_error_loop", "sig1", "err", "out")
            .unwrap();
        kernel
            .jobs()
            .enqueue(EnqueueJobInput {
                agent_id: "proj-a".into(),
                lane: Some("long_term".into()),
                title: "long term task".into(),
                prompt: "advance".into(),
                ..Default::default()
            })
            .unwrap();

        kernel.wake_mind_ops_for_suspended().await;
        let ops_heal_dirs = hub_control.directives().list_active_directives().unwrap();
        let heal_dir = ops_heal_dirs
            .iter()
            .find(|d| d.target_brain == BRAIN_OPS_SESSION_ID && d.source == "autonomy_ops_heal")
            .cloned()
            .expect("expected brain-ops L2 self-heal directive");
        hub_control
            .cancel_directive(&heal_dir.id, "clear slot for long-term promotion test")
            .unwrap();

        kernel.wake_mind_strategy_for_long_term().await;
        let active = hub_control.directives().list_active_directives().unwrap();
        assert!(
            active
                .iter()
                .any(|d| d.target_brain == BRAIN_OPS_SESSION_ID
                    && d.source == "autonomy_long_term"),
            "expected brain-ops long_term promotion directive in {active:?}"
        );
    }

    #[test]
    fn merge_mesh_client_deduplicates_online_native_by_mesh_id_and_normalized_name() {
        let mut clients = vec![
            json!({
                "id": "c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18",
                "name": "DESKTOP-SK8HL3A 桌面端",
                "os": "windows",
                "online": true,
                "mesh_node_id": "c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18",
                "acp_agents": [{"id": "codex", "available": true}],
                "source": "native"
            }),
            json!({
                "id": "69ecf875-ae1a-4681-9cfb-ecce3214f2ba",
                "name": "workstation",
                "os": "linux",
                "online": true,
                "mesh_node_id": null,
                "acp_agents": [{"id": "codex", "available": true}],
                "source": "native"
            }),
        ];

        merge_mesh_client_into_clients(
            &mut clients,
            json!({
                "id": "mesh:c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18",
                "name": "DESKTOP-SK8HL3A",
                "os": "windows",
                "online": true,
                "mesh_node_id": "c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18",
                "acp_agents": [{"id": "codex", "available": true}],
                "source": "mesh"
            }),
            None,
        );
        merge_mesh_client_into_clients(
            &mut clients,
            json!({
                "id": "mesh:a52e12ffa597b2806410baf880ae82aeaf43f3558c81c67fcc27ed068e397e62",
                "name": "workstation",
                "os": "linux",
                "online": true,
                "mesh_node_id": "a52e12ffa597b2806410baf880ae82aeaf43f3558c81c67fcc27ed068e397e62",
                "acp_agents": [{"id": "codex", "available": true}],
                "source": "mesh"
            }),
            None,
        );
        merge_mesh_client_into_clients(
            &mut clients,
            json!({
                "id": "mesh:standalone123456",
                "name": "remote-box",
                "os": "linux",
                "online": true,
                "mesh_node_id": "standalone123456",
                "acp_agents": [{"id": "claude", "available": true}],
                "source": "mesh"
            }),
            None,
        );

        assert_eq!(clients.len(), 3);
        assert_eq!(
            clients[1]["mesh_node_id"].as_str(),
            Some("a52e12ffa597b2806410baf880ae82aeaf43f3558c81c67fcc27ed068e397e62")
        );
        assert_eq!(clients[2]["id"].as_str(), Some("mesh:standalone123456"));
    }

    #[test]
    fn merge_mesh_client_promotes_mesh_row_when_native_lacks_acp() {
        let mut clients = vec![json!({
            "id": "dev-no-acp",
            "name": "WORK-M",
            "os": "windows",
            "online": true,
            "hands": true,
            "mesh_node_id": null,
            "acp_agents": [],
            "source": "native"
        })];

        merge_mesh_client_into_clients(
            &mut clients,
            json!({
                "id": "mesh:0c88b1732535b3db77e0668022150c94cd9f0fca4b5b4250bed2f872e812c4b2",
                "name": "WORK-M",
                "os": "windows",
                "online": true,
                "hands": true,
                "mesh_node_id": "0c88b1732535b3db77e0668022150c94cd9f0fca4b5b4250bed2f872e812c4b2",
                "acp_agents": [{"id": "codex", "available": true}],
                "source": "mesh"
            }),
            None,
        );

        assert_eq!(clients.len(), 1);
        assert_eq!(
            clients[0]["id"].as_str(),
            Some("mesh:0c88b1732535b3db77e0668022150c94cd9f0fca4b5b4250bed2f872e812c4b2")
        );
    }
}
