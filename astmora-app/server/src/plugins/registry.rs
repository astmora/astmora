use std::{
    collections::{BTreeMap, HashSet},
    net::IpAddr,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use base64::Engine as _;
use chrono::Utc;
use futures::{future::join_all, StreamExt as _};
use serde_json::{json, Value};

use astmora_core::capability::compute_tree_sha256;

use crate::{
    capability::blueprint::AgentBlueprint,
    config::ConfigStore,
    domain::{
        host_matches_allowlist, validate_id, CredentialFilter, CredentialKind, CredentialScope,
        CredentialStore, CredentialView, UpsertCredentialRequest,
    },
    runtime::Runtime,
    wecom::WeComBridge,
};

use super::{
    builtin_wecom::BuiltinWeComPluginManager,
    data_store::PluginDataStore,
    external::ExternalPluginManager,
    market::PluginMarketManager,
    protocol::{
        AddMarketSourceRequest, PluginMarketResponse, PluginMarketSource, PluginNetFetchRequest,
        PluginNetFetchResponse, PluginPermissions, PluginRecord, PluginRuntimeSnapshot,
        PluginSummaryStats, PluginTone, PluginUpsertCredentialRequest, PublishMarketPluginRequest,
        PublishMarketPluginResult, UpdatePluginConfigRequest, UpsertSkillPluginRequest,
    },
    runtime_manager::ManagedRuntimeStatus,
    skill_plugins::{
        BundledPluginUi, NativePluginModule, SkillPluginManager, SyncNativeModuleRequest,
    },
    supervisor::{PluginEventBus, PluginRuntimeSupervisor},
    sync::{
        export_plugin_pack, install_plugin_pack_verified, PluginPackBundle, PluginSyncCoordinator,
        SyncCatalogEntry, SyncCatalogResponse,
    },
};

const MAX_NET_FETCH_BODY_BYTES: usize = 4 * 1024 * 1024;
const CLOUD_METADATA_HOSTS: &[&str] = &["metadata.google.internal", "metadata.goog"];

#[derive(Clone)]
pub struct PluginRegistry {
    builtin_wecom: BuiltinWeComPluginManager,
    skill: SkillPluginManager,
    external: ExternalPluginManager,
    market: PluginMarketManager,
    supervisor: PluginRuntimeSupervisor,
    events: PluginEventBus,
    credentials: CredentialStore,
    net_http: reqwest::Client,
    sync: PluginSyncCoordinator,
}

impl PluginRegistry {
    pub fn new(
        credentials: CredentialStore,
        config: ConfigStore,
        runtime: Runtime,
        wecom: WeComBridge,
    ) -> Self {
        let events = PluginEventBus::new();
        let data_dir = runtime.agents().paths().data_dir().to_path_buf();
        let supervisor = PluginRuntimeSupervisor::new(data_dir, credentials.clone(), events.clone());
        let builtin_wecom = BuiltinWeComPluginManager::new(wecom);
        let skill = SkillPluginManager::new(credentials.clone(), config.clone(), runtime.clone());
        let external =
            ExternalPluginManager::new(credentials.clone(), config.clone(), runtime.clone());
        let market = PluginMarketManager::new(config, runtime.clone());
        let net_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let sync = PluginSyncCoordinator::new();
        runtime.register_hook(Arc::new(external.prompt_hook()));
        skill.sync_declared_mcp_servers(&BTreeMap::new());
        Self {
            builtin_wecom,
            skill,
            external,
            market,
            supervisor,
            events,
            credentials,
            net_http,
            sync,
        }
    }

    pub fn sso_secret(&self) -> &str {
        self.supervisor.sso_secret()
    }

    pub fn publish_metadata_for(
        &self,
        id: &str,
    ) -> Option<super::app_gateway::PluginPublishMetadata> {
        self.skill.publish_metadata_for(id)
    }

    pub fn event_bus(&self) -> PluginEventBus {
        self.events.clone()
    }

    pub fn credentials(&self) -> &CredentialStore {
        &self.credentials
    }

    pub fn plugin_data_dir(&self, plugin_id: &str) -> PathBuf {
        self.supervisor.plugin_data_dir(plugin_id)
    }

    pub fn sync_coordinator(&self) -> PluginSyncCoordinator {
        self.sync.clone()
    }

    pub fn notify_local_data_changed(&self) {
        self.sync.notify_local_change();
    }

    pub fn build_sync_catalog(&self, data_store: &PluginDataStore) -> SyncCatalogResponse {
        let mut plugins = Vec::new();
        for (id, name, version, dir, enabled, has_runtime, has_ui, config_values) in
            self.skill.list_sync_catalog_items()
        {
            let Ok(tree_sha256) = compute_tree_sha256(&dir) else {
                continue;
            };
            plugins.push(SyncCatalogEntry {
                id,
                name,
                version,
                enabled,
                tree_sha256,
                has_runtime,
                has_ui,
                config_values,
            });
        }
        let kv_count = data_store
            .export_sync_entries(None)
            .map(|items| items.into_iter().filter(|e| e.deleted_at.is_none()).count())
            .unwrap_or(0);
        let credential_count = self
            .credentials
            .export_sync_records(None)
            .map(|items| items.into_iter().filter(|c| c.deleted_at.is_none()).count())
            .unwrap_or(0);
        SyncCatalogResponse {
            ok: true,
            server_time: Utc::now().to_rfc3339(),
            plugins,
            kv_count,
            credential_count,
        }
    }

    pub fn export_plugin_pack(&self, id: &str) -> Result<PluginPackBundle, String> {
        let (dir, version, enabled, config_values) = self.skill.plugin_pack_source(id)?;
        export_plugin_pack(&dir, id, &version, enabled, config_values)
    }

    pub async fn install_synced_plugin_pack(&self, pack: PluginPackBundle) -> Result<(), String> {
        let id = pack.id.clone();
        validate_id(&id).map_err(|e| format!("无效插件 ID: {e}"))?;
        // Stop any running local instance before swapping plugin files on disk
        self.supervisor.stop(&id).await;
        let is_app_pack = pack.files.iter().any(|f| {
            f.path
                .trim_start_matches("./")
                .eq_ignore_ascii_case(astmora_app_spec::APP_MANIFEST_FILENAME)
        });
        let dest_root = if is_app_pack {
            self.skill.apps_install_root()
        } else {
            self.skill.plugins_install_root()
        };
        install_plugin_pack_verified(&pack, &dest_root)?;
        if is_app_pack {
            // Remove any legacy `_ai/plugins/<id>` shadow copy so `_ai/apps/<id>/APP.yaml` is authoritative.
            let legacy_dir = self.skill.plugins_install_root().join(&id);
            if legacy_dir.is_dir() {
                let _ = std::fs::remove_dir_all(&legacy_dir);
            }
        }
        self.skill
            .apply_synced_state(&id, pack.enabled, &pack.config_values)?;
        let _ = self.reconcile_single_runtime(&id).await;
        self.events.publish(
            "plugin.updated",
            &id,
            json!({
                "action": "peer_sync_install",
                "tree_sha256": pack.tree_sha256,
            }),
        );
        Ok(())
    }

    pub async fn apply_synced_plugin_state(
        &self,
        id: &str,
        enabled: bool,
        config_values: &BTreeMap<String, Value>,
    ) -> Result<(), String> {
        self.skill.apply_synced_state(id, enabled, config_values)?;
        let _ = self.reconcile_single_runtime(id).await;
        Ok(())
    }

    /// Reconcile managed plugin runtimes and synchronize declarative `mcp_servers`.
    async fn reconcile_runtimes(&self) -> BTreeMap<String, PluginRuntimeSnapshot> {
        let launches = self.skill.list_managed_launches();
        let mut snaps = BTreeMap::new();
        let mut mcp_urls = BTreeMap::new();

        for (launch, enabled) in launches {
            let pid = launch.plugin_id.clone();
            let kind = launch.spec.kind.trim().to_ascii_lowercase();
            let snap = if enabled && kind == "http_service" && launch.spec.auto_start {
                match self.supervisor.ensure_started_nonblocking(&launch).await {
                    Ok(s) => s,
                    Err(err) => PluginRuntimeSnapshot {
                        kind,
                        state: "error".to_owned(),
                        error: Some(err),
                        ..Default::default()
                    },
                }
            } else {
                if !enabled && kind == "http_service" {
                    self.supervisor.stop(&pid).await;
                }
                self.supervisor
                    .status_for(&pid, Some(&launch.spec), enabled)
                    .await
                    .unwrap_or_default()
            };
            if enabled {
                if let Some(ref url) = snap.mcp_url {
                    mcp_urls.insert(pid.clone(), url.clone());
                }
            }
            snaps.insert(pid, snap);
        }

        self.skill.sync_declared_mcp_servers(&mcp_urls);
        snaps
    }

    async fn reconcile_single_runtime(&self, id: &str) -> Option<PluginRuntimeSnapshot> {
        let Some((launch, enabled)) = self.skill.managed_launch_for(id) else {
            let live_mcps = self.supervisor.all_running_mcp_urls().await;
            self.skill.sync_declared_mcp_servers(&live_mcps);
            return None;
        };
        let kind = launch.spec.kind.trim().to_ascii_lowercase();
        let snap = if enabled && kind == "http_service" && launch.spec.auto_start {
            match self.supervisor.ensure_started_nonblocking(&launch).await {
                Ok(s) => s,
                Err(err) => PluginRuntimeSnapshot {
                    kind,
                    state: "error".to_owned(),
                    error: Some(err),
                    ..Default::default()
                },
            }
        } else {
            if !enabled && kind == "http_service" {
                self.supervisor.stop(id).await;
            }
            self.supervisor
                .status_for(id, Some(&launch.spec), enabled)
                .await
                .unwrap_or_default()
        };

        let live_mcps = self.supervisor.all_running_mcp_urls().await;
        self.skill.sync_declared_mcp_servers(&live_mcps);
        Some(snap)
    }

    pub async fn list_all(&self) -> (PluginSummaryStats, Vec<PluginRecord>) {
        let mut records = self.builtin_wecom.list_records().await;
        let mut seen: HashSet<String> = records.iter().map(|r| r.manifest.id.clone()).collect();

        let runtime_snaps = self.reconcile_runtimes().await;
        for rec in self.skill.list_records_with_runtimes(&runtime_snaps) {
            if seen.insert(rec.manifest.id.clone()) {
                records.push(rec);
            }
        }

        let stored_list = self.external.load_stored();
        let ext_records = join_all(
            stored_list
                .iter()
                .map(|stored| self.external.record_for(stored)),
        )
        .await;
        for rec in ext_records {
            if seen.insert(rec.manifest.id.clone()) {
                records.push(rec);
            }
        }

        let mut summary = PluginSummaryStats {
            total: records.len(),
            ..Default::default()
        };
        for rec in &records {
            if rec.status.enabled {
                summary.enabled += 1;
            }
            if rec.status.enabled && rec.status.tone == PluginTone::Online {
                summary.online += 1;
            }
            summary.attention_total += rec.status.attention_count;
        }
        (summary, records)
    }

    pub async fn get_record(&self, id: &str, include_body: bool) -> Result<PluginRecord, String> {
        if self.builtin_wecom.contains(id) {
            return self.builtin_wecom.get_record(id, include_body).await;
        }
        if let Some(stored) = self.external.load_stored().into_iter().find(|p| p.id == id) {
            return Ok(self.external.record_for(&stored).await);
        }
        let runtime_snap = self.reconcile_single_runtime(id).await;
        self.skill.get_record_with_runtime(id, include_body, runtime_snap)
    }

    pub async fn update_config(
        &self,
        id: &str,
        req: UpdatePluginConfigRequest,
    ) -> Result<PluginRecord, String> {
        if self.builtin_wecom.contains(id) {
            let rec = self.builtin_wecom.update_config(id, req).await?;
            self.events.publish("plugin.updated", id, json!({ "enabled": rec.status.enabled }));
            return Ok(rec);
        }
        if self.external.load_stored().iter().any(|p| p.id == id) {
            let rec = self.external.update_config(id, req).await?;
            self.events.publish("plugin.updated", id, json!({ "enabled": rec.status.enabled }));
            return Ok(rec);
        }
        if self.skill.contains(id) {
            let _ = self.skill.update_config(id, req)?;
            let runtime_snap = self.reconcile_single_runtime(id).await;
            let rec = self.skill.get_record_with_runtime(id, true, runtime_snap)?;
            self.events.publish("plugin.updated", id, json!({ "enabled": rec.status.enabled }));
            return Ok(rec);
        }
        Err(format!("未找到插件 `{id}`"))
    }

    pub async fn upsert_skill_plugin(
        &self,
        req: UpsertSkillPluginRequest,
    ) -> Result<PluginRecord, String> {
        let trimmed = req.id.trim().to_owned();
        if self.builtin_wecom.contains(&trimmed) {
            return Err(format!("内置官方插件 `{trimmed}` 不支持被自定义覆盖"));
        }
        let rec = self.skill.upsert_skill_plugin(req)?;
        let live_mcps = self.supervisor.all_running_mcp_urls().await;
        self.skill.sync_declared_mcp_servers(&live_mcps);
        self.events.publish("plugin.updated", &trimmed, json!({ "action": "upsert" }));
        Ok(rec)
    }

    /// Creates or updates a standalone Workbench App (`_ai/apps/<id>/APP.yaml`).
    pub async fn upsert_workbench_app(
        &self,
        req: UpsertSkillPluginRequest,
    ) -> Result<PluginRecord, String> {
        let trimmed = req.id.trim().to_owned();
        if self.builtin_wecom.contains(&trimmed) {
            return Err(format!("内置系统通道 `{trimmed}` 不支持被应用覆盖"));
        }
        let rec = self.skill.upsert_workbench_app(req)?;
        let live_mcps = self.supervisor.all_running_mcp_urls().await;
        self.skill.sync_declared_mcp_servers(&live_mcps);
        self.events.publish(
            "plugin.updated",
            &trimmed,
            json!({ "action": "upsert_app", "storage_root": "apps" }),
        );
        Ok(rec)
    }

    /// Lists only standalone Workbench Apps (`kind == PluginKind::App`) with app-only summary stats.
    pub async fn list_workbench_apps(&self) -> (PluginSummaryStats, Vec<PluginRecord>) {
        let (_, all) = self.list_all().await;
        let apps: Vec<PluginRecord> = all
            .into_iter()
            .filter(|r| r.manifest.kind == super::protocol::PluginKind::App)
            .collect();
        let mut summary = PluginSummaryStats {
            total: apps.len(),
            ..Default::default()
        };
        for rec in &apps {
            if rec.status.enabled {
                summary.enabled += 1;
            }
            if rec.status.enabled && rec.status.tone == PluginTone::Online {
                summary.online += 1;
            }
            summary.attention_total += rec.status.attention_count;
        }
        (summary, apps)
    }

    /// Resolves an installed app/plugin pack directory on disk (used by App Store publisher).
    pub fn pack_source_dir(&self, id: &str) -> Result<PathBuf, String> {
        let (dir, _, _, _) = self.skill.plugin_pack_source(id)?;
        Ok(dir)
    }

    /// Reconciles managed runtime, MCP registration, and realtime events after App Store install.
    pub async fn finalize_app_store_install(&self, app_id: &str) -> Result<PluginRecord, String> {
        let runtime_snap = self.reconcile_single_runtime(app_id).await;
        let rec = self.skill.get_record_with_runtime(app_id, true, runtime_snap)?;
        self.events.publish(
            "plugin.updated",
            app_id,
            json!({ "action": "app_store_install", "storage_root": "apps" }),
        );
        Ok(rec)
    }

    /// Stops managed runtime for a single app/plugin without deleting its config/credentials.
    pub async fn stop_runtime_for(&self, id: &str) {
        self.supervisor.stop(id).await;
    }

    /// Stops runtime and cleans up metadata/credentials/MCP/agent-grants after App Store uninstall.
    pub async fn finalize_app_store_uninstall(&self, app_id: &str) {
        self.supervisor.stop(app_id).await;
        self.skill.cleanup_after_uninstall(app_id);
        self.events.publish(
            "plugin.removed",
            app_id,
            json!({ "action": "app_store_uninstall" }),
        );
    }

    pub async fn remove_plugin(&self, id: &str) -> Result<(), String> {
        if self.builtin_wecom.contains(id) {
            return self.builtin_wecom.remove(id);
        }
        if self.external.load_stored().iter().any(|p| p.id == id) {
            let res = self.external.remove(id);
            if res.is_ok() {
                self.events.publish("plugin.removed", id, json!({}));
            }
            return res;
        }
        self.supervisor.stop(id).await;
        let res = self.skill.remove(id);
        if res.is_ok() {
            self.events.publish("plugin.removed", id, json!({}));
        }
        res
    }

    pub async fn register_external(&self, base_url: &str) -> Result<PluginRecord, String> {
        let rec = self.external.register_from_url(base_url).await?;
        self.events.publish("plugin.updated", &rec.manifest.id, json!({ "action": "register_external" }));
        Ok(rec)
    }

    pub async fn refresh_external(&self, id: &str) -> Result<PluginRecord, String> {
        let rec = self.external.refresh(id).await?;
        self.events.publish("plugin.updated", id, json!({ "action": "refresh_external" }));
        Ok(rec)
    }

    pub fn remove_external(&self, id: &str) -> Result<(), String> {
        let res = self.external.remove(id);
        if res.is_ok() {
            self.events.publish("plugin.removed", id, json!({}));
        }
        res
    }

    pub async fn list_market(&self) -> PluginMarketResponse {
        self.market.list_market().await
    }

    pub async fn sync_market(&self) -> PluginMarketResponse {
        self.market.sync_sources().await
    }

    pub fn add_market_source(
        &self,
        req: AddMarketSourceRequest,
    ) -> Result<Vec<PluginMarketSource>, String> {
        self.market.add_source(req)
    }

    pub fn remove_market_source(&self, id: &str) -> Result<Vec<PluginMarketSource>, String> {
        self.market.remove_source(id)
    }

    pub async fn install_market_plugin(
        &self,
        source_id: Option<&str>,
        plugin_id: &str,
        version: Option<&str>,
    ) -> Result<PluginRecord, String> {
        self.market
            .install_plugin(source_id, plugin_id, version)
            .await?;
        let runtime_snap = self.reconcile_single_runtime(plugin_id).await;
        let rec = self.skill.get_record_with_runtime(plugin_id, true, runtime_snap)?;
        self.events.publish("plugin.updated", plugin_id, json!({ "action": "install" }));
        Ok(rec)
    }

    /// Market-aware uninstall for plugins.
    /// Also clears the agent-grant / disabled / values / MCP / runtime bookkeeping.
    pub async fn uninstall_market_plugin(&self, plugin_id: &str) -> Result<(), String> {
        self.supervisor.stop(plugin_id).await;
        self.market.uninstall_plugin(plugin_id).await?;
        self.skill.cleanup_after_uninstall(plugin_id);
        self.events.publish("plugin.removed", plugin_id, json!({}));
        Ok(())
    }

    pub async fn install_market_blueprint(
        &self,
        source_id: Option<&str>,
        blueprint_id: &str,
    ) -> Result<(AgentBlueprint, Vec<String>), String> {
        let res = self.market.install_blueprint(source_id, blueprint_id).await?;
        let _ = self.reconcile_runtimes().await;
        Ok(res)
    }

    pub async fn publish_market_plugin(
        &self,
        req: PublishMarketPluginRequest,
    ) -> Result<PublishMarketPluginResult, String> {
        let (src_dir, _ver, _enabled, _cfg) = self.skill.plugin_pack_source(&req.id)?;
        let res = self
            .market
            .publish_plugin(
                &src_dir,
                &req.id,
                req.source_id.as_deref(),
                req.version.as_deref(),
            )
            .await?;
        self.events.publish(
            "plugin.updated",
            &res.id,
            json!({
                "action": "publish",
                "source_id": res.source_id,
                "version": res.version,
            }),
        );
        Ok(res)
    }

    pub fn bundle_ui_html(&self, id: &str) -> Result<BundledPluginUi, String> {
        self.skill.bundle_ui_html(id)
    }

    pub fn bundle_ui_html_for_entry(
        &self,
        id: &str,
        entry: Option<&str>,
    ) -> Result<BundledPluginUi, String> {
        self.skill.bundle_ui_html_for_entry(id, entry)
    }

    pub fn bundle_ui_module_for_entry(
        &self,
        id: &str,
        entry: Option<&str>,
    ) -> Result<NativePluginModule, String> {
        self.skill.bundle_ui_module_for_entry(id, entry)
    }

    pub fn sync_local_native_module(
        &self,
        req: SyncNativeModuleRequest,
    ) -> Result<NativePluginModule, String> {
        self.skill.sync_local_native_module(req)
    }

    pub fn get_local_native_module(
        &self,
        id: &str,
        entry: Option<&str>,
    ) -> Result<Option<NativePluginModule>, String> {
        self.skill.get_local_native_module(id, entry)
    }

    pub fn read_ui_asset(
        &self,
        id: &str,
        rel_path: &str,
    ) -> Result<(Vec<u8>, &'static str), String> {
        self.skill.read_ui_asset(id, rel_path)
    }

    pub fn read_app_icon(&self, id: &str) -> Result<(Vec<u8>, &'static str), String> {
        self.skill.read_app_icon(id)
    }

    /// Unified RPC gateway for any plugin (managed `http_service`, on-demand `script_rpc`, or external `rpc_url`).
    pub async fn call_rpc(&self, id: &str, method: &str, params: Value) -> Result<Value, String> {
        if self.external.load_stored().iter().any(|p| p.id == id) {
            return self.external.call_rpc(id, method, params).await;
        }
        let Some((launch, enabled)) = self.skill.managed_launch_for(id) else {
            return Err(format!("插件 `{id}` 未声明可用的后端 RPC 运行时"));
        };
        if !enabled {
            return Err(format!("插件 `{id}` 当前已停用，无法执行 RPC"));
        }
        self.supervisor.call_managed_rpc(&launch, method, params).await
    }

    /// Introspect available RPC methods and CLI metadata for a Workbench App (`Skill + CLI`).
    pub async fn list_app_methods(&self, id: &str) -> Result<Value, String> {
        let rec = self.get_record(id, false).await?;
        let mut methods: Vec<Value> = Vec::new();
        let mut methods_source = "none";
        let mut introspection_error: Option<String> = None;

        if rec.manifest.has_rpc && rec.status.enabled {
            match self.call_rpc(id, "rpc.methods", json!({})).await {
                Ok(val) => {
                    if let Some(arr) = val.get("methods").and_then(Value::as_array) {
                        methods = arr.clone();
                        methods_source = "rpc.methods";
                    } else if let Some(arr) = val.as_array() {
                        methods = arr.clone();
                        methods_source = "rpc.methods";
                    }
                }
                Err(err) => {
                    introspection_error = Some(err);
                }
            }
        }

        Ok(json!({
            "ok": true,
            "id": rec.manifest.id,
            "name": rec.manifest.name,
            "version": rec.manifest.version,
            "kind": rec.manifest.kind,
            "enabled": rec.status.enabled,
            "has_rpc": rec.manifest.has_rpc,
            "has_cli": rec.manifest.has_cli,
            "has_skill_doc": rec.manifest.has_skill_doc,
            "cli_entry": rec.manifest.cli_entry,
            "cli_command": rec.manifest.cli_command,
            "runtime_state": rec.status.runtime.as_ref().map(|r| r.state.as_str()),
            "methods_source": methods_source,
            "methods": methods,
            "introspection_error": introspection_error,
            "usage": {
                "list_methods": format!("astmora app methods {}", rec.manifest.id),
                "call_rpc": format!("astmora app call {} <method> --json '{{}}'", rec.manifest.id),
                "read_skill": format!("astmora app skill {}", rec.manifest.id),
                "run_cli": rec.manifest.cli_entry.as_ref().map(|_| format!("astmora app run {} -- --help", rec.manifest.id)),
            }
        }))
    }

    /// Execute an app's declared `agent.cli.entry` script safely inside the app root.
    pub async fn run_app_cli(&self, id: &str, args: &[String]) -> Result<Value, String> {
        let Some((launch, entry, enabled)) = self.skill.cli_launch_for(id) else {
            return Err(format!(
                "应用 `{id}` 未声明独立 CLI 脚本（`agent.cli.entry`）；如需调用应用后端能力，请使用 `astmora app call {id} <method>`"
            ));
        };
        if !enabled {
            return Err(format!("应用 `{id}` 当前已停用，无法执行 CLI"));
        }
        self.supervisor.run_cli_script(&launch, &entry, args).await
    }

    pub async fn list_managed_runtimes(&self) -> Vec<ManagedRuntimeStatus> {
        self.supervisor.runtime_manager().list_runtimes_status().await
    }

    pub async fn ensure_managed_runtime(&self, name: &str) -> Result<ManagedRuntimeStatus, String> {
        let status = self
            .supervisor
            .runtime_manager()
            .ensure_named_runtime(name)
            .await?;
        self.supervisor.clear_failed_starts().await;
        let _ = self.reconcile_runtimes().await;
        Ok(status)
    }

    pub async fn runtime_status(&self, id: &str) -> Result<PluginRuntimeSnapshot, String> {
        let Some((launch, enabled)) = self.skill.managed_launch_for(id) else {
            return Err(format!("插件 `{id}` 未声明托管运行时"));
        };
        self.supervisor
            .status_for(id, Some(&launch.spec), enabled)
            .await
            .ok_or_else(|| format!("插件 `{id}` 运行时状态不可用"))
    }

    pub async fn restart_runtime(&self, id: &str) -> Result<PluginRuntimeSnapshot, String> {
        let Some((launch, enabled)) = self.skill.managed_launch_for(id) else {
            return Err(format!("插件 `{id}` 未声明托管运行时"));
        };
        if !enabled {
            return Err(format!("插件 `{id}` 当前已停用，请先启用后再重启"));
        }
        let snap = self.supervisor.restart(&launch).await?;
        let live_mcps = self.supervisor.all_running_mcp_urls().await;
        self.skill.sync_declared_mcp_servers(&live_mcps);
        Ok(snap)
    }

    /// Resolve the live loopback base URL (`http://127.0.0.1:<port>`) for a managed `http_service`
    /// plugin so Astmora's generic `/api/plugins/{id}/app/*` gateway can reverse-proxy HTTP, SSE,
    /// and WebSocket traffic seamlessly across localhost, LAN, WAN, and Mesh clients.
    pub async fn managed_runtime_base_url(&self, id: &str) -> Result<String, String> {
        let Some((launch, enabled)) = self.skill.managed_launch_for(id) else {
            return Err(format!("插件 `{id}` 未声明托管 HTTP 服务运行时"));
        };
        if !enabled {
            return Err(format!("插件 `{id}` 当前已停用"));
        }
        if launch.spec.kind.trim().to_ascii_lowercase() != "http_service" {
            return Err(format!("插件 `{id}` 不是托管 http_service 运行时"));
        }
        let snap = if let Some(s) = self
            .supervisor
            .status_for(id, Some(&launch.spec), enabled)
            .await
            .filter(|s| s.state == "running" && s.base_url.is_some())
        {
            s
        } else {
            self.supervisor.ensure_started(&launch).await?
        };
        snap.base_url
            .ok_or_else(|| format!("插件 `{id}` 托管服务尚未就绪"))
    }

    fn plugin_credential_tag(plugin_id: &str) -> String {
        format!("plugin:{plugin_id}")
    }

    fn is_credential_owned_by_plugin(plugin_id: &str, view: &CredentialView) -> bool {
        let tag = Self::plugin_credential_tag(plugin_id);
        let legacy_id = format!("plugin-{plugin_id}");
        view.id.eq_ignore_ascii_case(&legacy_id)
            || view.created_by.eq_ignore_ascii_case(&tag)
            || view.tags.iter().any(|t| t.eq_ignore_ascii_case(&tag))
    }

    fn is_credential_visible_to_plugin(
        plugin_id: &str,
        perms: &PluginPermissions,
        view: &CredentialView,
    ) -> bool {
        if Self::is_credential_owned_by_plugin(plugin_id, view) {
            return true;
        }
        let kind_str = view.kind.as_str();
        perms.credential_kinds.iter().any(|k| {
            let norm = k.trim().to_ascii_lowercase().replace('-', "_");
            norm == "*" || norm == kind_str
        })
    }

    /// List non-secret Astmora Vault credential metadata visible to this plugin.
    /// Secrets are NEVER included in the returned views.
    pub fn list_plugin_credentials(
        &self,
        plugin_id: &str,
        kind: Option<&str>,
        tag: Option<&str>,
        q: Option<&str>,
    ) -> Result<Vec<CredentialView>, String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let Some((perms, enabled)) = self.skill.permissions_for(plugin_id) else {
            return Err(format!("未找到插件 `{plugin_id}`"));
        };
        if !enabled {
            return Err(format!("插件 `{plugin_id}` 当前已停用"));
        }
        let parsed_kind = match kind
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
        {
            Some(raw) => Some(CredentialKind::parse(raw).map_err(|e| e.to_string())?),
            None => None,
        };
        let filter = CredentialFilter {
            system: None,
            kind: parsed_kind,
            scope: None,
            tag: tag.map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned),
            query: q.map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned),
            include_disabled: true,
        };
        let (all_views, _) = self
            .credentials
            .list_views(&filter)
            .map_err(|e| format!("读取凭证库失败: {e}"))?;
        Ok(all_views
            .into_iter()
            .filter(|v| Self::is_credential_visible_to_plugin(plugin_id, &perms, v))
            .collect())
    }

    /// Upsert an encrypted credential directly into Astmora's central Vault on behalf of a plugin.
    pub fn upsert_plugin_credential(
        &self,
        plugin_id: &str,
        req: PluginUpsertCredentialRequest,
    ) -> Result<CredentialView, String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let Some((perms, enabled)) = self.skill.permissions_for(plugin_id) else {
            return Err(format!("未找到插件 `{plugin_id}`"));
        };
        if !enabled {
            return Err(format!("插件 `{plugin_id}` 当前已停用"));
        }
        let cred_id = req.id.trim().to_owned();
        validate_id(&cred_id).map_err(|e| format!("无效凭证 ID: {e}"))?;

        // Prevent overwriting an unrelated system/user credential unless the plugin owns it
        // or explicitly declares permission for that credential kind.
        if let Ok(Some(existing)) = self.credentials.get_view(&cred_id) {
            if !Self::is_credential_visible_to_plugin(plugin_id, &perms, &existing) {
                return Err(format!(
                    "无权修改不属于插件 `{plugin_id}` 的已有凭证 `{cred_id}`"
                ));
            }
        }

        let kind = match req.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(CredentialKind::parse(raw).map_err(|e| e.to_string())?),
            None => Some(CredentialKind::Custom),
        };
        let plugin_tag = Self::plugin_credential_tag(plugin_id);
        let mut tags = req.tags.unwrap_or_default();
        if !tags.iter().any(|t| t.eq_ignore_ascii_case(&plugin_tag)) {
            tags.push(plugin_tag.clone());
        }
        let upsert_req = UpsertCredentialRequest {
            id: cred_id.clone(),
            name: req.name,
            kind,
            system: req.system.or_else(|| Some(plugin_id.to_owned())),
            base_url: req.base_url,
            allowed_hosts: req.allowed_hosts,
            tags: Some(tags),
            description: req.description,
            scope: Some(CredentialScope::Global),
            public_fields: req.public_fields,
            secrets: req.secrets,
            merge_secrets: req.merge_secrets,
            remove_secret_fields: req.remove_secret_fields,
            env_mapping: None,
            auth_spec: None,
            require_approval: None,
            enabled: req.enabled.or(Some(true)),
            expires_at: None,
            created_by: Some(plugin_tag.clone()),
        };
        let view = self
            .credentials
            .upsert(upsert_req)
            .map_err(|e| format!("保存凭证失败: {e}"))?;
        let _ = self.credentials.record_usage(
            &view.id,
            &plugin_tag,
            "",
            "plugin_upsert",
            "",
            true,
            "upserted via plugin credentials API",
            false,
        );
        self.events.publish(
            "plugin.credentials_changed",
            plugin_id,
            json!({ "credential_id": view.id, "action": "upsert" }),
        );
        self.notify_local_data_changed();
        Ok(view)
    }

    /// Delete a plugin-owned credential from Astmora's central Vault.
    pub fn delete_plugin_credential(&self, plugin_id: &str, cred_id: &str) -> Result<bool, String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        validate_id(cred_id).map_err(|e| format!("无效凭证 ID: {e}"))?;
        let Some((_, enabled)) = self.skill.permissions_for(plugin_id) else {
            return Err(format!("未找到插件 `{plugin_id}`"));
        };
        if !enabled {
            return Err(format!("插件 `{plugin_id}` 当前已停用"));
        }
        let Some(existing) = self
            .credentials
            .get_view(cred_id)
            .map_err(|e| format!("查询凭证失败: {e}"))?
        else {
            return Ok(false);
        };
        if !Self::is_credential_owned_by_plugin(plugin_id, &existing) {
            return Err(format!(
                "出于安全限制，插件 `{plugin_id}` 仅可删除自己创建的凭证（请前往全局「凭证管理」删除 `{cred_id}`）"
            ));
        }
        let deleted = self
            .credentials
            .delete(cred_id)
            .map_err(|e| format!("删除凭证失败: {e}"))?;
        if deleted {
            self.events.publish(
                "plugin.credentials_changed",
                plugin_id,
                json!({ "credential_id": cred_id, "action": "delete" }),
            );
            self.notify_local_data_changed();
        }
        Ok(deleted)
    }

    /// Host-authenticated Vault secret resolution exclusively for a plugin's live managed backend process.
    /// Browser sandboxes NEVER receive `host_token` and therefore cannot call this endpoint.
    pub async fn resolve_credential_for_runtime(
        &self,
        plugin_id: &str,
        host_token: &str,
        cred_id: &str,
    ) -> Result<Value, String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        validate_id(cred_id).map_err(|e| format!("无效凭证 ID: {e}"))?;
        if !self.supervisor.verify_host_token(plugin_id, host_token).await {
            return Err("无效的托管插件进程授权令牌".to_owned());
        }
        let Some((perms, enabled)) = self.skill.permissions_for(plugin_id) else {
            return Err(format!("未找到插件 `{plugin_id}`"));
        };
        if !enabled {
            return Err(format!("插件 `{plugin_id}` 当前已停用"));
        }
        let resolved = self
            .credentials
            .resolve_unscoped(cred_id)
            .map_err(|e| format!("解析凭证 `{cred_id}` 失败: {e}"))?;
        if !resolved.view.enabled || resolved.view.is_expired {
            return Err(format!("凭证 `{cred_id}` 已停用或已过期"));
        }
        if !Self::is_credential_visible_to_plugin(plugin_id, &perms, &resolved.view) {
            return Err(format!(
                "插件 `{plugin_id}` 未声明访问 `{}` 类凭证 `{cred_id}` 的权限",
                resolved.view.kind.as_str()
            ));
        }
        let actor = Self::plugin_credential_tag(plugin_id);
        let _ = self.credentials.record_usage(
            cred_id,
            &actor,
            "",
            "plugin_runtime_resolve",
            &resolved.view.base_url,
            true,
            "resolved by managed plugin runtime",
            true,
        );
        Ok(json!({
            "id": resolved.view.id,
            "name": resolved.view.name,
            "kind": resolved.view.kind.as_str(),
            "system": resolved.view.system,
            "base_url": resolved.view.base_url,
            "public_fields": resolved.view.public_fields,
            "secrets": resolved.secrets(),
        }))
    }

    /// Verify that a plugin is enabled and allowed to inspect Astmora Mesh peer metadata (`mesh:read` or `network_domains`).
    pub fn verify_plugin_mesh_read(&self, plugin_id: &str) -> Result<(), String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let Some((perms, enabled)) = self.skill.permissions_for(plugin_id) else {
            return Err(format!("未找到插件 `{plugin_id}`"));
        };
        if !enabled {
            return Err(format!("插件 `{plugin_id}` 当前已停用"));
        }
        let has_net = !perms.network_domains.is_empty();
        let has_scope = self.skill.get_record(plugin_id, false).ok().is_some_and(|rec| {
            rec.status
                .nav_entry
                .as_ref()
                .is_some_and(|n| n.bridge_scopes.iter().any(|s| s == "mesh:read"))
                || rec.manifest.contributes.workbench_panels.iter().any(|p| {
                    p.bridge_scopes.iter().any(|s| s == "mesh:read")
                })
        });
        if !has_scope && !has_net {
            return Err(format!(
                "插件 `{plugin_id}` 未声明 `mesh:read` 权限或网络域名白名单"
            ));
        }
        Ok(())
    }

    /// Verify host token + plugin enabled + `permissions.network_domains` allowlist before opening
    /// a loopback Mesh TCP forward tunnel on behalf of a managed plugin runtime.
    pub async fn verify_runtime_mesh_forward(
        &self,
        plugin_id: &str,
        host_token: &str,
        remote_host: &str,
    ) -> Result<(), String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        if !self.supervisor.verify_host_token(plugin_id, host_token).await {
            return Err("无效的托管插件进程授权令牌".to_owned());
        }
        let Some((perms, enabled)) = self.skill.permissions_for(plugin_id) else {
            return Err(format!("未找到插件 `{plugin_id}`"));
        };
        if !enabled {
            return Err(format!("插件 `{plugin_id}` 当前已停用"));
        }
        let clean_host = remote_host.trim();
        if clean_host.is_empty() {
            return Err("缺少目标主机地址".to_owned());
        }
        if perms.network_domains.is_empty() {
            return Err(format!(
                "插件 `{plugin_id}` 未在 PLUGIN.yaml 的 `permissions.network_domains` 中声明允许访问的网络域名"
            ));
        }
        let wildcard = perms.network_domains.iter().any(|d| d.trim() == "*");
        if !wildcard && !host_matches_allowlist(clean_host, &perms.network_domains) {
            return Err(format!(
                "目标主机 `{clean_host}` 不在插件 `{plugin_id}` 声明的 `network_domains` 白名单中"
            ));
        }
        Ok(())
    }

    /// Authorizes a managed Workbench App runtime process to inspect or toggle this host's local
    /// Mesh Exit capture-sink hook (`POST/GET /api/plugins/{id}/runtime/mesh/capture-sink`).
    pub async fn verify_runtime_mesh_capture_sink(
        &self,
        plugin_id: &str,
        host_token: &str,
    ) -> Result<(), String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        if !self.supervisor.verify_host_token(plugin_id, host_token).await {
            return Err("无效的托管插件进程授权令牌".to_owned());
        }
        let Some((perms, enabled)) = self.skill.permissions_for(plugin_id) else {
            return Err(format!("未找到插件 `{plugin_id}`"));
        };
        if !enabled {
            return Err(format!("插件 `{plugin_id}` 当前已停用"));
        }
        if perms.network_domains.is_empty() {
            return Err(format!(
                "插件 `{plugin_id}` 未声明 `permissions.network_domains`，无法接管本机 Mesh 抓包流"
            ));
        }
        Ok(())
    }

    /// Zero-trust server-side HTTP proxy (`window.astmora.net.fetch`) for sandboxed HTML plugins:
    /// enforces `permissions.network_domains` allowlist and injects Astmora Vault secrets
    /// server-side (`{{secret:<field>}}` or credential `auth_spec`) so plaintext keys never touch the iframe.
    pub async fn proxy_net_fetch(
        &self,
        plugin_id: &str,
        req: PluginNetFetchRequest,
    ) -> Result<PluginNetFetchResponse, String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let Some((perms, enabled)) = self.skill.permissions_for(plugin_id) else {
            return Err(format!("未找到插件 `{plugin_id}`"));
        };
        if !enabled {
            return Err(format!("插件 `{plugin_id}` 当前已停用"));
        }

        let raw_url = req.url.trim();
        if raw_url.is_empty()
            || raw_url.len() > 4096
            || raw_url.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err("请求地址为空或包含非法字符".to_owned());
        }
        let parsed = reqwest::Url::parse(raw_url).map_err(|e| format!("无法解析请求地址: {e}"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("仅支持 http:// 或 https:// 协议".to_owned());
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err("请求地址不得内嵌用户名或密码，请使用凭证库注入".to_owned());
        }
        let host = parsed
            .host_str()
            .map(|h| h.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_ascii_lowercase())
            .filter(|h| !h.is_empty())
            .ok_or_else(|| "请求地址缺少有效主机名".to_owned())?;
        if CLOUD_METADATA_HOSTS.contains(&host.as_str()) {
            return Err(format!("禁止访问云元数据主机 `{host}`"));
        }
        if let Ok(ip) = host.parse::<IpAddr>() {
            let forbidden = match ip {
                IpAddr::V4(v4) => {
                    v4.is_unspecified() || v4.is_link_local() || v4.is_broadcast() || v4.is_multicast()
                }
                IpAddr::V6(v6) => {
                    v6.is_unspecified()
                        || v6.is_multicast()
                        || (v6.segments()[0] & 0xffc0) == 0xfe80
                        || v6.to_ipv4_mapped().is_some_and(|v4| {
                            v4.is_unspecified() || v4.is_link_local() || v4.is_broadcast() || v4.is_multicast()
                        })
                }
            };
            if forbidden {
                return Err(format!("禁止访问保留网络地址 `{host}`"));
            }
        }
        if !host_matches_allowlist(&host, &perms.network_domains) {
            return Err(format!(
                "目标主机 `{host}` 不在插件 `{plugin_id}` 声明的 permissions.network_domains 白名单内"
            ));
        }

        let method_str = req
            .method
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("GET")
            .to_ascii_uppercase();
        let method = match method_str.as_str() {
            "GET" => reqwest::Method::GET,
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            "PATCH" => reqwest::Method::PATCH,
            "DELETE" => reqwest::Method::DELETE,
            "HEAD" => reqwest::Method::HEAD,
            other => return Err(format!("不支持的 HTTP 方法 `{other}`")),
        };

        let mut headers = req.headers;
        if let Some(raw_cid) = req
            .credential_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            validate_id(raw_cid).map_err(|e| format!("无效凭证 ID: {e}"))?;
            let resolved = self
                .credentials
                .resolve_unscoped(raw_cid)
                .map_err(|e| format!("解析凭证 `{raw_cid}` 失败: {e}"))?;
            if !resolved.view.enabled || resolved.view.is_expired {
                return Err(format!("凭证 `{raw_cid}` 已停用或已过期"));
            }
            if !Self::is_credential_visible_to_plugin(plugin_id, &perms, &resolved.view) {
                return Err(format!(
                    "插件 `{plugin_id}` 未声明使用 `{}` 类凭证 `{raw_cid}` 的权限",
                    resolved.view.kind.as_str()
                ));
            }
            if !resolved.view.allowed_hosts.is_empty()
                && !host_matches_allowlist(&host, &resolved.view.allowed_hosts)
            {
                return Err(format!(
                    "凭证 `{raw_cid}` 不允许发送至主机 `{host}`"
                ));
            }

            // Substitute `{{secret:<key>}}` placeholders inside headers server-side.
            let mut substituted_any = false;
            for val in headers.values_mut() {
                for (sk, sv) in resolved.secrets() {
                    let needle = format!("{{{{secret:{sk}}}}}");
                    if val.contains(&needle) {
                        *val = val.replace(&needle, sv);
                        substituted_any = true;
                    }
                }
            }
            // If caller did not supply explicit Authorization/secret template, apply standard default auth header.
            if !substituted_any
                && !headers
                    .keys()
                    .any(|k| k.eq_ignore_ascii_case("authorization"))
            {
                match resolved.view.kind {
                    CredentialKind::BearerToken => {
                        if let Some(tok) = resolved
                            .field("token")
                            .or_else(|| resolved.field("access_token"))
                            .or_else(|| resolved.field("api_key"))
                        {
                            headers.insert("Authorization".to_owned(), format!("Bearer {tok}"));
                        }
                    }
                    CredentialKind::ApiKey => {
                        if let Some(key) = resolved
                            .field("api_key")
                            .or_else(|| resolved.field("token"))
                        {
                            headers.insert("X-API-Key".to_owned(), key.to_owned());
                        }
                    }
                    CredentialKind::BasicAuth => {
                        let user = resolved
                            .view
                            .public_fields
                            .get("username")
                            .map(String::as_str)
                            .or_else(|| resolved.field("username"))
                            .unwrap_or("");
                        let pass = resolved.field("password").unwrap_or("");
                        let encoded = base64::engine::general_purpose::STANDARD
                            .encode(format!("{user}:{pass}"));
                        headers.insert("Authorization".to_owned(), format!("Basic {encoded}"));
                    }
                    _ => {}
                }
            }

            let actor = Self::plugin_credential_tag(plugin_id);
            let _ = self.credentials.record_usage(
                raw_cid,
                &actor,
                "",
                "plugin_net_fetch",
                raw_url,
                true,
                &format!("{method_str} {host}"),
                true,
            );
        }

        let timeout = Duration::from_millis(req.timeout_ms.unwrap_or(15_000).clamp(500, 30_000));
        let mut builder = self.net_http.request(method, parsed).timeout(timeout);
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("host") || k.eq_ignore_ascii_case("content-length") {
                continue;
            }
            if let (Ok(hn), Ok(hv)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(&v),
            ) {
                builder = builder.header(hn, hv);
            }
        }
        if let Some(body) = req.body {
            match body {
                Value::String(s) => builder = builder.body(s),
                other => builder = builder.json(&other),
            }
        }

        let resp = builder
            .send()
            .await
            .map_err(|e| format!("代理请求失败: {e}"))?;
        let status = resp.status().as_u16();
        let ok = resp.status().is_success();
        let mut out_headers = BTreeMap::new();
        for (k, v) in resp.headers() {
            if k.as_str().eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            if let Ok(s) = v.to_str() {
                out_headers.insert(k.as_str().to_owned(), s.to_owned());
            }
        }
        if resp
            .content_length()
            .is_some_and(|n| n > MAX_NET_FETCH_BODY_BYTES as u64)
        {
            return Err("代理响应体超过 4 MB 上限".to_owned());
        }
        let mut buf = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("读取代理响应失败: {e}"))?;
            if buf.len().saturating_add(chunk.len()) > MAX_NET_FETCH_BODY_BYTES {
                return Err("代理响应体超过 4 MB 上限".to_owned());
            }
            buf.extend_from_slice(&chunk);
        }
        let body = String::from_utf8_lossy(&buf).into_owned();
        let json_val = serde_json::from_str::<Value>(&body).ok();
        Ok(PluginNetFetchResponse {
            status,
            ok,
            headers: out_headers,
            body,
            json: json_val,
        })
    }

    /// Expose installed Astmora Workbench Apps (`mijia-home`, `ops-studio`, `astmora-studio`, etc.)
    /// as a direct, zero-fork host tool (`app_call`) for agents and intelligence-hub main sessions.
    pub fn tool_provider(&self) -> Arc<dyn astmora_core::runtime::ToolProvider> {
        Arc::new(WorkbenchAppToolProvider {
            registry: self.clone(),
        })
    }
}

struct WorkbenchAppToolProvider {
    registry: PluginRegistry,
}

fn app_call_tool_def() -> astmora_core::llm::ToolDefinition {
    astmora_core::llm::ToolDefinition {
        name: "app_call".into(),
        description: "直接调用已安装的 Astmora 工作台应用 RPC（如 `mijia-home` 米家智能家居查/控设备、`ops-studio` 运维、`astmora-studio` 项目管理等），无需 bash 或开子 Fork。action=list 查看可用应用；action=methods 查某应用支持的 RPC 方法与参数；action=call 直接执行。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "methods", "call"],
                    "description": "list: 列出已启用的工作台应用；methods: 查看指定应用的所有 RPC 方法与入参 schema；call: 直接调用指定应用的 RPC 方法。"
                },
                "app_id": {
                    "type": "string",
                    "description": "工作台应用 ID（例如 mijia-home、ops-studio、astmora-studio），methods 和 call 必填。"
                },
                "method": {
                    "type": "string",
                    "description": "要调用的 RPC 方法名（例如 devices.list、devices.state_slim、devices.set_property），action=call 必填。"
                },
                "params": {
                    "type": "object",
                    "description": "传给 RPC 方法的 JSON 参数对象（也可写为 arguments，默认 {}）。"
                },
                "arguments": {
                    "type": "object",
                    "description": "params 的别名，兼容不同调用写法。"
                }
            },
            "required": ["action"]
        }),
    }
}

fn plugin_restart_tool_def() -> astmora_core::llm::ToolDefinition {
    astmora_core::llm::ToolDefinition {
        name: "plugin_restart".into(),
        description: "一键重启插件型 MCP HTTP 长驻服务（会话内改插件 scripts 后必须重启才生效，本工具完成「精确停旧进程 → 重新拉起 → 同步声明式 mcp_servers」托管闭环，替代手工 pkill/setsid 配方）。传入 plugin_id 即返回重启后的运行时快照（pid/端口/base_url/mcp_url）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "plugin_id": {
                    "type": "string",
                    "description": "要重启的插件 ID（例如 product-selector、astmora-studio），必须是已启用且声明了托管 http_service 运行时的插件。"
                }
            },
            "required": ["plugin_id"]
        }),
    }
}

#[async_trait::async_trait]
impl astmora_core::runtime::ToolProvider for WorkbenchAppToolProvider {
    fn id(&self) -> &str {
        "astmora-workbench-apps"
    }

    fn tools_for_session(
        &self,
        _agent: &astmora_core::domain::AgentConfig,
        kind: astmora_core::domain::SessionKind,
    ) -> Vec<astmora_core::llm::ToolDefinition> {
        match kind {
            astmora_core::domain::SessionKind::Main
            | astmora_core::domain::SessionKind::Fork
            | astmora_core::domain::SessionKind::Background => {
                vec![app_call_tool_def(), plugin_restart_tool_def()]
            }
            astmora_core::domain::SessionKind::Compact
            | astmora_core::domain::SessionKind::Review => Vec::new(),
        }
    }

    fn hub_tool_scope(&self, name: &str) -> Option<astmora_core::runtime::HubToolScope> {
        use astmora_core::runtime::HubToolScope;
        if name == "app_call" || name == "plugin_restart" {
            Some(HubToolScope::OPS_BRAIN | HubToolScope::FORK_GENERAL)
        } else {
            None
        }
    }

    fn tool_activation_policy(
        &self,
        name: &str,
        agent: &astmora_core::domain::AgentConfig,
        _session: &astmora_core::domain::HotSession,
    ) -> Option<astmora_core::runtime::ToolActivationPolicy> {
        use astmora_core::runtime::ToolActivationPolicy;
        match name {
            "app_call" => Some(ToolActivationPolicy::Resident),
            "plugin_restart" => {
                if agent.is_hub {
                    Some(ToolActivationPolicy::DeferredGroup {
                        group: "hub_admin",
                        network_gated: false,
                    })
                } else if agent.id == "app-builder" {
                    Some(ToolActivationPolicy::Resident)
                } else {
                    Some(ToolActivationPolicy::DeferredGroup {
                        group: "orchestration",
                        network_gated: false,
                    })
                }
            }
            _ => None,
        }
    }

    fn classify_safety(
        &self,
        name: &str,
        arguments: &Value,
    ) -> astmora_core::runtime::ToolSafetyClass {
        if name == "plugin_restart" {
            // Restarting a managed plugin runtime is a supervisor action, not a workspace write.
            return astmora_core::runtime::ToolSafetyClass::ExclusiveSerial;
        }
        if name == "app_call" {
            let action = arguments
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("list")
                .trim()
                .to_ascii_lowercase();
            if matches!(action.as_str(), "list" | "methods") {
                return astmora_core::runtime::ToolSafetyClass::ReadOnlySpeculative;
            }
        }
        astmora_core::runtime::ToolSafetyClass::ExclusiveSerial
    }

    async fn execute(
        &self,
        _ctx: &astmora_core::runtime::ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<astmora_core::runtime::ToolExecutionOutput> {
        if name == "plugin_restart" {
            return Some(self.exec_plugin_restart(arguments).await);
        }
        if name != "app_call" {
            return None;
        }
        Some(self.exec_app_call(arguments).await)
    }
}

impl WorkbenchAppToolProvider {
    /// Managed one-shot restart of a plugin MCP HTTP service: precise stop of the old process
    /// (supervisor-owned PID, immune to pkill self-match), respawn, and declarative
    /// `mcp_servers` resync. Replaces the manual pgrep/setsid recipe for plugin script edits.
    async fn exec_plugin_restart(&self, args: &Value) -> astmora_core::runtime::ToolExecutionOutput {
        use astmora_core::runtime::ToolExecutionOutput;
        let Some(plugin_id) = args
            .get("plugin_id")
            .or_else(|| args.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolExecutionOutput::err("plugin_restart 缺少必填参数 `plugin_id`");
        };
        if let Err(err) = validate_id(plugin_id) {
            return ToolExecutionOutput::err(format!("无效的 plugin_id '{plugin_id}': {err}"));
        }
        match self.registry.restart_runtime(plugin_id).await {
            Ok(runtime) => ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "plugin_id": plugin_id,
                "action": "restart",
                "runtime": runtime,
            })),
            Err(err) => ToolExecutionOutput::err(err),
        }
    }

    async fn exec_app_call(&self, args: &Value) -> astmora_core::runtime::ToolExecutionOutput {
        use astmora_core::runtime::ToolExecutionOutput;
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("list")
            .trim()
            .to_ascii_lowercase();
        match action.as_str() {
            "list" => {
                let (_stats, records) = self.registry.list_workbench_apps().await;
                let apps: Vec<Value> = records
                    .into_iter()
                    .filter(|rec| rec.status.enabled)
                    .map(|rec| {
                        json!({
                            "id": rec.manifest.id,
                            "name": rec.manifest.name,
                            "description": rec.manifest.description,
                            "has_rpc": rec.manifest.has_rpc,
                            "runtime_state": rec.status.runtime.as_ref().map(|r| r.state.as_str()),
                        })
                    })
                    .collect();
                ToolExecutionOutput::ok_json(json!({ "ok": true, "apps": apps }))
            }
            "methods" => {
                let Some(app_id) = args
                    .get("app_id")
                    .or_else(|| args.get("id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("app_call(action='methods') 缺少必填参数 `app_id`");
                };
                if let Err(err) = validate_id(app_id) {
                    return ToolExecutionOutput::err(format!("无效的 app_id '{app_id}': {err}"));
                }
                match self.registry.list_app_methods(app_id).await {
                    Ok(val) => {
                        // Compact response so ACP engines never spill large boilerplate to disk.
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "id": val.get("id"),
                            "name": val.get("name"),
                            "enabled": val.get("enabled"),
                            "has_rpc": val.get("has_rpc"),
                            "runtime_state": val.get("runtime_state"),
                            "methods": val.get("methods").cloned().unwrap_or_else(|| json!([])),
                            "introspection_error": val.get("introspection_error"),
                        }))
                    }
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "call" => {
                let Some(app_id) = args
                    .get("app_id")
                    .or_else(|| args.get("id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("app_call(action='call') 缺少必填参数 `app_id`");
                };
                if let Err(err) = validate_id(app_id) {
                    return ToolExecutionOutput::err(format!("无效的 app_id '{app_id}': {err}"));
                }
                let Some(method) = args
                    .get("method")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("app_call(action='call') 缺少必填参数 `method`");
                };
                let params = match args.get("params").or_else(|| args.get("arguments")) {
                    None | Some(Value::Null) => json!({}),
                    Some(v @ Value::Object(_)) => v.clone(),
                    Some(_) => {
                        return ToolExecutionOutput::err("参数 `params` 必须是 JSON 对象");
                    }
                };
                match self.registry.call_rpc(app_id, method, params).await {
                    Ok(result) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "app_id": app_id,
                        "method": method,
                        "result": result,
                    })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "无效的 app_call action '{other}'（支持 'list'、'methods'、'call'）"
            )),
        }
    }
}

#[cfg(test)]
mod plugin_restart_tests {
    use super::plugin_restart_tool_def;

    #[test]
    fn plugin_restart_tool_def_declares_required_plugin_id() {
        let def = plugin_restart_tool_def();
        assert_eq!(def.name, "plugin_restart");
        let required = def
            .parameters
            .get("required")
            .and_then(|r| r.as_array())
            .expect("required array");
        assert!(
            required.iter().any(|v| v.as_str() == Some("plugin_id")),
            "plugin_restart must require plugin_id: {def:?}"
        );
    }
}
