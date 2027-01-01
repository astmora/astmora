use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::CapabilityRegistry,
    channels::ChannelManager,
    config::ConfigStore,
    daemon::DaemonManager,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, CollabStore, CredentialStore, DataPaths,
        HubTaskStore, ScheduleStore, SessionStore,
    },
    groups::GroupManager,
    http::{router_with_all_extensions_daemon_mesh_groups_wecom_and_channels, AppState},
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
    mesh::MeshManager,
    runtime::{record_process_panic, CompactPolicy, Runtime, RuntimePolicy, SchedulerConfig},
    web_access::{ServerWebAccess, ServerWebAccessConfig},
    wecom::WeComBridge,
};

#[derive(Clone, Debug, Default)]
pub struct ServerOptions {
    pub home: Option<PathBuf>,
    pub bind: Option<String>,
    pub workspace_root: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub db_path: Option<PathBuf>,
    pub web_access_override: Option<ServerWebAccessConfig>,
    pub quiet_logs: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DaemonFileConfig {
    #[serde(default)]
    pub bind: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub data_dir: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub public_urls: Vec<String>,
}

fn default_user_root() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

pub fn resolve_astmora_root() -> Option<PathBuf> {
    std::env::var("ASTMORA_ROOT")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Default workspace/vault directory when neither `ASTMORA_ROOT` nor an explicit workspace is set:
/// - Windows: `%USERPROFILE%\Documents\Astmora`
/// - Linux / macOS: `~/workspace`
pub fn default_workspace_dir() -> Option<PathBuf> {
    if let Some(root) = resolve_astmora_root() {
        return Some(root.join("workspace"));
    }
    let user_root = default_user_root()?;
    #[cfg(windows)]
    {
        Some(user_root.join("Documents").join("Astmora"))
    }
    #[cfg(not(windows))]
    {
        Some(user_root.join("workspace"))
    }
}

/// Default local SSD data directory (SQLite DBs, indexes, caches):
/// - If `ASTMORA_ROOT` or explicit `ASTMORA_HOME` is set: `<home>/data`
/// - Windows (fresh install): `%LOCALAPPDATA%\astmora\data` (falls back to `<home>\data` if already populated)
/// - Linux / macOS: `<home>/data` (i.e. `~/.astmora/data`)
fn default_data_dir_for_home(home: &Path, custom_home: bool) -> PathBuf {
    let home_data = home.join("data");
    if custom_home {
        return home_data;
    }
    #[cfg(windows)]
    {
        if !home_data.join("astmora.db").is_file() && !home_data.join("astmora-next.db").is_file() {
            if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
                if !local_app_data.is_empty() {
                    return PathBuf::from(local_app_data).join("astmora").join("data");
                }
            }
        }
    }
    home_data
}

pub fn resolve_astmora_home(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    if let Ok(env_home) = std::env::var("ASTMORA_HOME") {
        let trimmed = env_home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(root) = resolve_astmora_root().or_else(default_user_root) {
        return root.join(".astmora");
    }
    PathBuf::from(".astmora")
}

fn load_env_file_if_present(path: &Path) {
    if !path.is_file() {
        return;
    }
    let Ok(content) = std::fs::read_to_string(path) else {
        return;
    };
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty() || std::env::var_os(key).is_some() {
            continue;
        }
        let val = v.trim();
        let unquoted = if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            &val[1..val.len() - 1]
        } else {
            val
        };
        std::env::set_var(key, unquoted);
    }
}

fn load_user_env_files(home: &Path, custom_home: bool) {
    load_env_file_if_present(&home.join("server.env"));
    if custom_home {
        return;
    }
    let legacy_candidate = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".config")))
        .map(|base| base.join("astmora").join("server.env"));
    if let Some(legacy) = legacy_candidate {
        load_env_file_if_present(&legacy);
    }
}

fn load_daemon_file_config(home: &Path) -> DaemonFileConfig {
    let path = home.join("daemon.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return DaemonFileConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Discover layered capability roots for `astmora-server`:
/// 1. Primary workspace root (`<workspace>/_ai`, or `ASTMORA_CAPABILITIES_DIR`)
/// 2. Optional explicit app fallback (`ASTMORA_APP_CAPABILITIES_DIR`)
/// 3. Optional built-in server capabilities (`astmora-app/server/capabilities/`, when present)
/// 4. Core built-in fallback roots (`ASTMORA_CORE_CAPABILITIES_DIR`, `astmora-core/capabilities/`,
///    and materialized compiled-in core capabilities under `<data_dir>/builtin-capabilities/`)
pub fn discover_app_capabilities(workspace_root: &Path) -> CapabilityRegistry {
    discover_app_capabilities_with_data_dir(workspace_root, None)
}

pub fn discover_app_capabilities_with_data_dir(
    workspace_root: &Path,
    data_dir: Option<&Path>,
) -> CapabilityRegistry {
    let mut reg = CapabilityRegistry::discover_with_data_dir(workspace_root, data_dir);
    if let Ok(raw) = std::env::var("ASTMORA_APP_CAPABILITIES_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_dir() {
                reg = reg.with_fallback_root(p);
            }
        }
    }
    let app_builtin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    if app_builtin.is_dir() {
        reg = reg.with_fallback_root(app_builtin);
    }
    reg
}

pub fn resolve_runtime_env() -> String {
    match std::env::var("ASTMORA_ENV")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("dev") => "dev".to_owned(),
        Some("lab") => "lab".to_owned(),
        Some("prod") | None | Some("") => "prod".to_owned(),
        Some(other) => other.to_owned(),
    }
}

pub fn is_non_prod_env() -> bool {
    resolve_runtime_env() != "prod"
}

pub async fn run_server(opts: ServerOptions) -> Result<(), String> {
    let default_panic_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        record_process_panic();
        default_panic_hook(info);
    }));

    let astmora_root = resolve_astmora_root();
    let custom_home = opts.home.is_some()
        || astmora_root.is_some()
        || std::env::var_os("ASTMORA_HOME").is_some_and(|v| !v.is_empty());
    let home = resolve_astmora_home(opts.home.as_deref());
    let _ = std::fs::create_dir_all(&home);
    load_user_env_files(&home, custom_home);
    let file_cfg = load_daemon_file_config(&home);

    let explicit_workspace = opts.workspace_root.or_else(|| {
        std::env::var("ASTMORA_NEXT_WORKSPACE_ROOT")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    });

    let probe_workspace = explicit_workspace
        .clone()
        .or_else(|| {
            file_cfg
                .workspace
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .or_else(default_workspace_dir)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    let data_dir = opts
        .data_dir
        .or_else(|| {
            std::env::var("ASTMORA_NEXT_DATA_DIR")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| {
            file_cfg
                .data_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| {
            let legacy_data = probe_workspace.join(".data");
            if legacy_data.join("astmora.db").is_file()
                || legacy_data.join("astmora-next.db").is_file()
            {
                legacy_data
            } else {
                default_data_dir_for_home(&home, custom_home)
            }
        });

    // Unified Workspace & Vault root resolution:
    // explicit --workspace / ASTMORA_NEXT_WORKSPACE_ROOT > ASTMORA_VAULT_DIR >
    // `<data_dir>/vault-config.json` > `daemon.json` workspace >
    // `<ASTMORA_ROOT>/workspace` or OS user default (`~/workspace` on Unix,
    // `%USERPROFILE%\Documents\Astmora` on Windows) > current_dir().
    let workspace_root = explicit_workspace
        .or_else(|| {
            std::env::var("ASTMORA_VAULT_DIR")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| {
            crate::domain::read_vault_path_config(&data_dir)
                .vault_dir
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or(probe_workspace);
    let _ = std::fs::create_dir_all(&workspace_root);

    let db_path = opts
        .db_path
        .or_else(|| {
            std::env::var("ASTMORA_NEXT_DB_PATH")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| {
            promote_legacy_next_db(&data_dir);
            data_dir.join("astmora.db")
        });

    let paths = DataPaths::with_workspace(data_dir, db_path, workspace_root.clone());

    let shared_db = open_shared_sqlite(paths.db_path())
        .map_err(|e| format!("open shared astmora sqlite: {e}"))?;

    let config = ConfigStore::from_shared(shared_db.clone())
        .map_err(|e| format!("init system_configs schema: {e}"))?;
    let config_boot = config
        .bootstrap_inject_env()
        .map_err(|e| format!("bootstrap config center env injection: {e}"))?;

    let default_filter = if opts.quiet_logs {
        "astmora_server=warn,astmora_core=warn,tower_http=warn"
    } else {
        "astmora_server=info,astmora_core=info,tower_http=info"
    };
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| default_filter.into());
    let use_json_logs = std::env::var("ASTMORA_LOG_FORMAT")
        .ok()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("json"));
    if use_json_logs {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .json()
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .try_init();
    }

    let bind = opts
        .bind
        .or_else(|| {
            std::env::var("ASTMORA_NEXT_BIND")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            file_cfg
                .bind
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "127.0.0.1:8000".to_owned());

    let win_bridge = astmora_core::llm::acp::catalog::bridge_windows_service_user_env(&[
        workspace_root.as_path(),
        home.as_path(),
        paths.data_dir(),
    ]);
    if win_bridge.user_home.is_some()
        || win_bridge.codex_home.is_some()
        || win_bridge.claude_config_dir.is_some()
    {
        tracing::info!(
            user_home = ?win_bridge.user_home,
            codex_home = ?win_bridge.codex_home,
            claude_config_dir = ?win_bridge.claude_config_dir,
            "bridged Windows service profile environment to desktop user CLI directories"
        );
    }

    let llm_store = match LlmStore::from_shared(shared_db.clone()) {
        Ok(store) => Some(store),
        Err(error) => {
            tracing::warn!(%error, path = %paths.db_path().display(), "falling back to in-memory LLM store");
            LlmStore::open_in_memory().ok()
        }
    };

    let llm = LlmHub::from_env(llm_store).map_err(|e| format!("initialize LlmHub: {e}"))?;
    let reaper = llm.acp().spawn_idle_reaper();

    let agents = AgentStore::new(paths.clone());
    let (hub, builtin_specialists) = agents
        .ensure_builtin_agents_bootstrapped()
        .map_err(|e| format!("bootstrap built-in system agents: {e}"))?;
    match agents.cleanup_legacy_governance_agents() {
        Ok(removed) if !removed.is_empty() => {
            tracing::info!(?removed, "cleaned up retired standalone governance officer agents");
        }
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(%err, "cleanup retired governance officer agents failed");
        }
    }
    let _ = crate::hub_control::seed_balanced_if_unset(&config);
    let _ = crate::hub_control::seed_autonomy_if_unset(&config);
    let sessions = SessionStore::new(paths.clone());
    sessions
        .load_or_create_main(&hub.id)
        .await
        .map_err(|e| format!("bootstrap intelligence-hub main session: {e}"))?;
    for specialist in &builtin_specialists {
        sessions
            .load_or_create_main(&specialist.id)
            .await
            .map_err(|e| format!("bootstrap builtin specialist `{}` main session: {e}", specialist.id))?;
    }

    let archive = ArchiveStore::from_shared(shared_db.clone())
        .map_err(|e| format!("init archive schema: {e}"))?;
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone())
        .map_err(|e| format!("init memory schema: {e}"))?;
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone())
        .map_err(|e| format!("init hub_tasks schema: {e}"))?;
    let schedules = ScheduleStore::from_shared(shared_db.clone())
        .map_err(|e| format!("init schedules schema: {e}"))?;
    let collab = CollabStore::from_shared(shared_db.clone())
        .map_err(|e| format!("init collab schema: {e}"))?;
    let bus = AttentionBus::from_shared(shared_db.clone())
        .map_err(|e| format!("init service_notices attention bus: {e}"))?;
    let devices = DeviceHub::from_shared(shared_db.clone())
        .map_err(|e| format!("init devices bridge hub: {e}"))?;
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone())
        .map_err(|e| format!("init credentials vault store: {e}"))?;
    let capabilities = discover_app_capabilities_with_data_dir(&workspace_root, Some(paths.data_dir()));
    let compact_policy = CompactPolicy::from_env();

    let runtime = Runtime::from_llm_hub(
        &llm,
        agents,
        sessions,
        archive,
        memory,
        tasks,
        schedules,
        collab,
        capabilities.clone(),
        compact_policy,
        &workspace_root,
    )
    .with_credentials(credentials.clone())
    .with_runtime_policy(RuntimePolicy::managed_workbench())
    .with_capability_plugin_enabled(false);
    {
        match config.load_security_policy() {
            Ok(Some(saved_policy)) => {
                runtime.set_security_policy(saved_policy);
            }
            Ok(None) => {
                let mut policy = runtime.security_policy();
                policy.allow_interactive_approvals = true;
                runtime.set_security_policy(policy);
            }
            Err(error) => {
                tracing::warn!(%error, "failed to load persisted security policy; using default");
                let mut policy = runtime.security_policy();
                policy.allow_interactive_approvals = true;
                runtime.set_security_policy(policy);
            }
        }
    }

    let browser = BrowserManager::new(paths.data_dir().to_path_buf());
    browser.set_credentials(credentials);
    runtime.register_tool_provider(bus.tool_provider());
    runtime.register_tool_provider(browser.tool_provider());
    devices.attach_to_runtime(&runtime);
    let bus_observer = bus.spawn_runtime_observer(&runtime);
    let browser_observer = browser.spawn_runtime_observer(&runtime);

    match runtime.recover_on_startup().await {
        Ok((recovered_tasks, cleaned_sessions)) if recovered_tasks > 0 || cleaned_sessions > 0 => {
            tracing::warn!(
                recovered_tasks,
                cleaned_sessions,
                "recovered stale in-flight compact tasks / orphan sessions on startup"
            );
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, "startup compaction recovery encountered an error");
        }
    }

    let runtime_env = resolve_runtime_env();
    let is_non_prod = runtime_env != "prod";
    let scheduler_config = SchedulerConfig::from_env();
    let scheduler_enabled =
        !is_non_prod || std::env::var("ASTMORA_DEV_SCHEDULER").ok().as_deref() == Some("1");
    runtime.set_scheduler_disabled_by_host(!scheduler_enabled);
    let scheduler = if scheduler_enabled {
        Some(runtime.spawn_scheduler(scheduler_config))
    } else {
        None
    };
    let shutdown_runtime = runtime.clone();
    let startup_status = runtime.runtime_status();

    let addr: SocketAddr = bind
        .parse()
        .map_err(|e| format!("invalid bind address '{bind}': {e}"))?;

    let web_access = ServerWebAccess::new(config.clone(), &workspace_root);
    let mesh_caps = {
        let mut extra = std::collections::BTreeMap::new();
        extra.insert(
            "workspace".to_owned(),
            serde_json::Value::String(workspace_root.display().to_string()),
        );
        let acp_agents = llm
            .acp()
            .list_agents()
            .into_iter()
            .filter(|a| a.available)
            .map(|a| a.id)
            .collect();
        astmora_mesh::proto::DeviceCapabilitiesDto {
            hands: true,
            full_disk: true,
            acp_agents,
            extra,
        }
    };
    let mesh = MeshManager::new_with_capabilities(config.clone(), home.clone(), mesh_caps);
    {
        let mesh_for_ingress = mesh.clone();
        web_access
            .set_ingress_port_callback(std::sync::Arc::new(move |port| {
                mesh_for_ingress.set_web_ui_ingress_port(port);
            }))
            .await;
    }
    let daemon = DaemonManager::new(
        config.clone(),
        workspace_root.clone(),
        addr.port(),
        addr.to_string(),
    );
    daemon.set_initial_overrides(
        file_cfg.name,
        if file_cfg.public_urls.is_empty() {
            None
        } else {
            Some(file_cfg.public_urls)
        },
    );

    let runtime_ws_root = workspace_root.display().to_string();
    let groups = GroupManager::new(config.clone(), mesh.clone(), bus.clone());
    let wecom = WeComBridge::new(
        runtime.clone(),
        config.clone(),
        runtime.credentials().clone(),
    );
    let channels =
        ChannelManager::new(paths.data_dir().to_path_buf(), runtime.clone(), bus.clone())?;
    let app = router_with_all_extensions_daemon_mesh_groups_wecom_and_channels(
        AppState {
            llm: llm.clone(),
            runtime: runtime.clone(),
            workspace_root,
            bus,
            devices,
            shared_db: shared_db.clone(),
            config: config.clone(),
        },
        browser.clone(),
        web_access.clone(),
        daemon.clone(),
        mesh.clone(),
        groups.clone(),
        wecom.clone(),
        channels.clone(),
    )
    .layer(axum::Extension(
        crate::http::daemon::AccountAuthPolicy::from_env_for_daemon(),
    ));
    astmora_control::init_platform_desktop();
    crate::devices::live_browser::register_local_browser_cdp_action();
    mesh.attach_router(app.clone()).await;
    let _group_bell_task = groups.spawn_bell_listener();
    let mesh_peer_sync_task = mesh.spawn_peer_sync();
    let mesh_exit_health_task = mesh.spawn_exit_health_probe();
    tokio::spawn({
        let mesh_boot = mesh.clone();
        async move {
            mesh_boot.start_if_configured().await;
        }
    });
    tokio::spawn({
        let wecom_boot = wecom.clone();
        async move {
            wecom_boot.start_if_configured().await;
        }
    });
    tokio::spawn({
        let channels_boot = channels.clone();
        async move {
            channels_boot.start_all_enabled().await;
        }
    });
    let updater_db_path = runtime.agents().paths().db_path().to_path_buf();
    let auto_updater = if !is_non_prod {
        crate::updater::spawn_auto_updater(config, updater_db_path)
    } else {
        None
    };
    web_access.attach_api_router(app.clone()).await;
    web_access.apply_on_startup(opts.web_access_override).await;

    // Bind the HTTP API listener only after router, engines, and web access are initialized so
    // desktop/browser clients never connect to a port before `axum::serve` is accepting requests.
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind astmora server on {addr}: {e}"))?;
    let bound_addr = listener.local_addr().unwrap_or(addr);
    daemon.set_runtime_bind(bound_addr);
    let lan_discovery = {
        let acp_llm = llm.clone();
        let lister: crate::lan_discovery::AcpLister = std::sync::Arc::new(move || {
            acp_llm
                .acp()
                .list_agents()
                .into_iter()
                .filter(|a| a.available)
                .map(|a| a.id)
                .collect()
        });
        crate::lan_discovery::spawn_responder(daemon.clone(), bound_addr, lister).await
    };

    // Proactively warm upstream `/models` discovery in the background so UI catalog requests
    // return immediately without stalling on external provider latency.
    let _ = llm.api().spawn_background_upstream_scan();

    let bridge_host = if bound_addr.ip().is_unspecified() {
        "127.0.0.1".to_owned()
    } else if bound_addr.ip().is_ipv6() {
        format!("[{}]", bound_addr.ip())
    } else {
        bound_addr.ip().to_string()
    };
    let server_origin = format!("http://{bridge_host}:{}", bound_addr.port());
    browser.set_server_origin(server_origin.clone());
    let bridge_token = std::env::var("ASTMORA_NEXT_MCP_BRIDGE_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let bridge_origin = std::env::var("ASTMORA_MCP_BRIDGE_ORIGIN")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| server_origin.clone());
    shutdown_runtime.configure_mcp_bridge(bridge_origin, bridge_token);

    if let Err(err) = crate::daemon::write_daemon_runtime_info(
        &home,
        &crate::daemon::DaemonRuntimeInfo {
            pid: std::process::id(),
            origin: server_origin.clone(),
            bind_addr: bound_addr.to_string(),
            workspace_root: runtime_ws_root,
            started_at: chrono::Utc::now().to_rfc3339(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            git_sha: startup_status.git_sha.clone(),
        },
    ) {
        tracing::warn!(%err, "failed to write daemon.runtime.json discovery file");
    }

    astmora_mesh::forward::register_blocked_local_jump_port(bound_addr.port());
    let web_view = web_access.state_view(false).await;
    if web_view.port != 0 {
        astmora_mesh::forward::register_blocked_local_jump_port(web_view.port);
    }
    tracing::info!(
        %bound_addr,
        env = %runtime_env,
        scheduler_enabled,
        home = %home.display(),
        git_sha = %startup_status.git_sha,
        data_dir = %paths.data_dir().display(),
        db_path = %paths.db_path().display(),
        capabilities_dir = %capabilities.root().display(),
        soft_threshold_tokens = compact_policy.soft_threshold_tokens(),
        scheduler_tick_secs = scheduler_config.tick_interval.as_secs(),
        probe_interval_secs = scheduler_config.probe_interval.as_secs(),
        pulse_interval_secs = scheduler_config.pulse_interval.as_secs(),
        config_env_injected = config_boot.injected_keys.len(),
        config_env_overrides = config_boot.skipped_external_overrides.len(),
        web_access_running = web_view.running,
        web_access_bind = %web_view.bind_address,
        "astmora daemon listening (primordial agent: intelligence-hub, builtin specialists: app-builder)"
    );

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let mut serve_task = tokio::spawn(async move {
        use axum::serve::ListenerExt;
        let nodelay_listener = listener.tap_io(|tcp_stream| {
            let _ = tcp_stream.set_nodelay(true);
        });
        axum::serve(
            nodelay_listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    tokio::select! {
        res = &mut serve_task => {
            match res {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(format!("serve astmora daemon: {e}")),
                Err(e) => return Err(format!("astmora daemon server task panicked: {e}")),
            }
        }
        () = shutdown_signal() => {
            tracing::info!("shutdown signal received; draining HTTP listener");
            let _ = shutdown_tx.send(());
            let grace_secs = std::env::var("ASTMORA_SHUTDOWN_GRACE_SECS")
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|v| *v >= 1 && *v <= 20)
                .unwrap_or(4);
            match tokio::time::timeout(std::time::Duration::from_secs(grace_secs), &mut serve_task).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(e))) => {
                    tracing::warn!(%e, "astmora daemon listener stopped with error during shutdown");
                }
                Ok(Err(e)) => {
                    tracing::warn!(%e, "astmora daemon server task join error during shutdown");
                }
                Err(_) => {
                    tracing::warn!(
                        grace_secs,
                        "graceful HTTP drain timed out with persistent WS/SSE clients; aborting listener to finish clean teardown"
                    );
                    serve_task.abort();
                }
            }
        }
    }

    let step_timeout = std::time::Duration::from_secs(3);
    if tokio::time::timeout(step_timeout, web_access.shutdown()).await.is_err() {
        tracing::warn!("web_access shutdown timed out");
    }
    if tokio::time::timeout(step_timeout, wecom.shutdown()).await.is_err() {
        tracing::warn!("wecom shutdown timed out");
    }
    if tokio::time::timeout(step_timeout, channels.shutdown()).await.is_err() {
        tracing::warn!("channels shutdown timed out");
    }
    if tokio::time::timeout(step_timeout, groups.shutdown()).await.is_err() {
        tracing::warn!("groups shutdown timed out");
    }
    mesh_peer_sync_task.abort();
    mesh_exit_health_task.abort();
    if tokio::time::timeout(step_timeout, mesh.shutdown()).await.is_err() {
        tracing::warn!("mesh shutdown timed out");
    }
    if let Some(handle) = auto_updater {
        handle.abort();
    }
    if let Some(handle) = lan_discovery {
        handle.abort();
    }
    if let Some(handle) = scheduler {
        handle.abort();
    }
    bus_observer.abort();
    browser_observer.abort();
    reaper.abort();
    if tokio::time::timeout(step_timeout, browser.shutdown()).await.is_err() {
        tracing::warn!("browser shutdown timed out");
    }
    crate::http::terminal::shutdown_all_terminals();
    let cancelled = shutdown_runtime.stop_all();
    if cancelled > 0 {
        tracing::info!(
            cancelled,
            "signalled active sessions and background workers to cancel during shutdown"
        );
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    }
    if tokio::time::timeout(
        std::time::Duration::from_secs(5),
        crate::plugins::shutdown_all_managed_runtimes(),
    )
    .await
    .is_err()
    {
        tracing::warn!("managed plugin runtimes shutdown timed out");
    }
    if tokio::time::timeout(step_timeout, shutdown_runtime.mcp().shutdown()).await.is_err() {
        tracing::warn!("mcp shutdown timed out");
    }
    if tokio::time::timeout(step_timeout, llm.shutdown()).await.is_err() {
        tracing::warn!("llm shutdown timed out");
    }
    if let Ok(conn) = shared_db.lock() {
        if let Err(err) = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);") {
            tracing::warn!(%err, "final shared SQLite WAL checkpoint on shutdown failed");
        }
    }
    crate::daemon::remove_daemon_runtime_info_if_pid(&home, std::process::id());
    tracing::info!("astmora daemon shut down cleanly");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

/// Losslessly promote legacy `astmora-next.db` into the canonical unified `astmora.db` file
/// (flushing any pending WAL frames first) when `astmora.db` does not exist or is a 0-byte stub.
fn promote_legacy_next_db(data_dir: &Path) {
    let canonical_db = data_dir.join("astmora.db");
    let legacy_db = data_dir.join("astmora-next.db");
    let legacy_len = std::fs::metadata(&legacy_db).map(|m| m.len()).unwrap_or(0);
    if legacy_len == 0 {
        return;
    }
    let canonical_len = std::fs::metadata(&canonical_db)
        .map(|m| m.len())
        .unwrap_or(0);
    if canonical_len > 0 {
        return;
    }

    if let Ok(conn) = rusqlite::Connection::open(&legacy_db) {
        let _ = conn.execute_batch("PRAGMA busy_timeout=5000; PRAGMA wal_checkpoint(TRUNCATE);");
    }

    if canonical_db.exists() {
        let _ = std::fs::remove_file(&canonical_db);
    }
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(data_dir.join(format!("astmora.db{suffix}")));
    }
    match std::fs::rename(&legacy_db, &canonical_db) {
        Ok(()) => {
            for suffix in ["-wal", "-shm"] {
                let _ = std::fs::remove_file(data_dir.join(format!("astmora-next.db{suffix}")));
            }
            eprintln!(
                "[astmora] migrated legacy database '{}' -> '{}'",
                legacy_db.display(),
                canonical_db.display()
            );
        }
        Err(err) => {
            eprintln!(
                "[astmora] warning: failed to rename '{}' -> '{}': {err}",
                legacy_db.display(),
                canonical_db.display()
            );
        }
    }
}
