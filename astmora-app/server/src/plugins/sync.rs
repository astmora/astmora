//! P2P Local-First Plugin Pack & Bidirectional Data Sync Engine.
//!
//! Enables Client B to execute plugins (frontend + backend) 100% locally on the computer
//! the user is operating (so "Direct / 直连" uses Client B's real network & IP), while
//! keeping plugin code packs, Credential Vault entries, `plugin_kv` state, and `${DATA_DIR}`
//! files bidirectionally synchronized with Host A over P2P.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex as StdMutex, OnceLock,
    },
    time::{Duration, Instant, UNIX_EPOCH},
};

use base64::Engine as _;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Notify};

use astmora_core::capability::{compute_tree_sha256, static_scan_pack};

use crate::domain::{
    validate_id, CredentialSyncMergeStats, CredentialSyncRecord,
};

use super::{
    data_store::{KvSyncMergeStats, PluginDataStore, PluginKvSyncRecord},
    registry::PluginRegistry,
};

const IGNORED_TREE_NAMES: &[&str] = &[".git", "__pycache__", ".DS_Store"];
const MAX_PACK_FILES: usize = 600;
const MAX_PACK_TOTAL_BYTES: usize = 48 * 1024 * 1024;
const MAX_DATA_DIR_FILES: usize = 128;
const MAX_DATA_DIR_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const REJECTED_PACK_COOLDOWN: Duration = Duration::from_secs(15 * 60);

fn rejected_pack_cache() -> &'static StdMutex<HashMap<(String, String), Instant>> {
    static CACHE: OnceLock<StdMutex<HashMap<(String, String), Instant>>> = OnceLock::new();
    CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn is_rejected_pack_cooled_down(plugin_id: &str, tree_sha256: &str) -> bool {
    if tree_sha256.is_empty() {
        return false;
    }
    let Ok(mut map) = rejected_pack_cache().lock() else {
        return false;
    };
    let key = (plugin_id.to_owned(), tree_sha256.to_owned());
    match map.get(&key) {
        Some(ts) if ts.elapsed() < REJECTED_PACK_COOLDOWN => true,
        Some(_) => {
            map.remove(&key);
            false
        }
        None => false,
    }
}

fn remember_rejected_pack(plugin_id: &str, tree_sha256: &str) {
    if tree_sha256.is_empty() {
        return;
    }
    if let Ok(mut map) = rejected_pack_cache().lock() {
        if map.len() > 256 {
            map.retain(|_, ts| ts.elapsed() < REJECTED_PACK_COOLDOWN);
        }
        map.insert((plugin_id.to_owned(), tree_sha256.to_owned()), Instant::now());
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncCatalogEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub tree_sha256: String,
    pub has_runtime: bool,
    pub has_ui: bool,
    #[serde(default)]
    pub config_values: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncCatalogResponse {
    pub ok: bool,
    pub server_time: String,
    pub plugins: Vec<SyncCatalogEntry>,
    pub kv_count: usize,
    pub credential_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginPackFile {
    pub path: String,
    pub content_b64: String,
    pub sha256: String,
    pub size_bytes: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginPackBundle {
    pub id: String,
    pub version: String,
    pub tree_sha256: String,
    pub enabled: bool,
    #[serde(default)]
    pub config_values: BTreeMap<String, Value>,
    pub files: Vec<PluginPackFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KvSyncExchangeRequest {
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub entries: Vec<PluginKvSyncRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KvSyncExchangeResponse {
    pub ok: bool,
    pub server_time: String,
    pub merged: KvSyncMergeStats,
    pub entries: Vec<PluginKvSyncRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialSyncExchangeRequest {
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub records: Vec<CredentialSyncRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialSyncExchangeResponse {
    pub ok: bool,
    pub server_time: String,
    pub merged: CredentialSyncMergeStats,
    pub records: Vec<CredentialSyncRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginDataFileEntry {
    pub path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub mtime_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_b64: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginDataFilesSyncRequest {
    #[serde(default)]
    pub files: Vec<PluginDataFileEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginDataFilesSyncResponse {
    pub ok: bool,
    pub plugin_id: String,
    pub applied: usize,
    pub files: Vec<PluginDataFileEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ConfigurePeerSyncRequest {
    /// Active Host A base URL (e.g. `http://10.123.45.2:8000` or local P2P proxy).
    /// Pass `null` or empty string to detach peer sync.
    #[serde(default)]
    pub peer_base_url: Option<String>,
    #[serde(default)]
    pub peer_device_token: Option<String>,
    #[serde(default)]
    pub peer_host_id: Option<String>,
    #[serde(default = "default_true")]
    pub sync_now: bool,
    /// Optional subset of plugin IDs to prioritize (empty = sync all host plugins).
    #[serde(default)]
    pub plugin_ids: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PeerSyncStatusSnapshot {
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_host_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub plugins_synced: usize,
    pub credentials_applied: usize,
    pub credentials_pushed: usize,
    pub kv_applied: usize,
    pub kv_pushed: usize,
    pub files_synced: usize,
}

#[derive(Clone, Debug, Default)]
struct PeerSyncState {
    peer_base_url: Option<String>,
    peer_device_token: Option<String>,
    peer_host_id: Option<String>,
    status: PeerSyncStatusSnapshot,
}

/// Manages background + write-through bidirectional P2P sync between Client B and Host A.
#[derive(Clone)]
pub struct PluginSyncCoordinator {
    state: Arc<Mutex<PeerSyncState>>,
    sync_lock: Arc<Mutex<()>>,
    push_notify: Arc<Notify>,
    bg_started: Arc<AtomicBool>,
    http: reqwest::Client,
    fs_sync: Arc<StdMutex<Option<crate::sync::FsSyncEngine>>>,
}

impl PluginSyncCoordinator {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(45))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            state: Arc::new(Mutex::new(PeerSyncState::default())),
            sync_lock: Arc::new(Mutex::new(())),
            push_notify: Arc::new(Notify::new()),
            bg_started: Arc::new(AtomicBool::new(false)),
            http,
            fs_sync: Arc::new(StdMutex::new(None)),
        }
    }

    /// Attaches the unified `FS Sync v1` engine so runtime plugin `${DATA_DIR}` files synchronize
    /// incrementally (Manifest diff + tombstones + conflict copies + resumable large-file xfer)
    /// instead of legacy full base64 dumps.
    pub fn attach_fs_sync(&self, fs_sync: crate::sync::FsSyncEngine) {
        if let Ok(mut guard) = self.fs_sync.lock() {
            *guard = Some(fs_sync);
        }
    }

    /// Wakes the background peer sync loop immediately after a local KV or Vault write on Client B.
    pub fn notify_local_change(&self) {
        self.push_notify.notify_one();
    }

    pub async fn status(&self) -> PeerSyncStatusSnapshot {
        self.state.lock().await.status.clone()
    }

    pub async fn configure_peer(
        &self,
        registry: PluginRegistry,
        data_store: PluginDataStore,
        req: ConfigurePeerSyncRequest,
    ) -> Result<PeerSyncStatusSnapshot, String> {
        let clean_url = req
            .peer_base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_owned());

        if let Some(ref url) = clean_url {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err("peer_base_url 必须是 http:// 或 https:// 地址".to_owned());
            }
        }

        {
            let mut guard = self.state.lock().await;
            let host_changed = guard.peer_base_url != clean_url;
            guard.peer_base_url = clean_url.clone();
            guard.peer_device_token = req
                .peer_device_token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            guard.peer_host_id = req
                .peer_host_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            guard.status.active = clean_url.is_some();
            guard.status.peer_base_url = clean_url.clone();
            guard.status.peer_host_id = guard.peer_host_id.clone();
            if host_changed {
                guard.status.last_error = None;
            }
        }

        if clean_url.is_some() {
            self.ensure_background_loop(registry.clone(), data_store.clone());
            if req.sync_now {
                let filter_set: BTreeSet<String> = req
                    .plugin_ids
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                return self
                    .run_sync_once(
                        &registry,
                        &data_store,
                        if filter_set.is_empty() {
                            None
                        } else {
                            Some(&filter_set)
                        },
                    )
                    .await;
            }
        }

        Ok(self.status().await)
    }

    fn ensure_background_loop(&self, registry: PluginRegistry, data_store: PluginDataStore) {
        if self.bg_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = this.push_notify.notified() => {
                        // Coalesce rapid consecutive local edits (e.g. batch writes)
                        tokio::time::sleep(Duration::from_millis(220)).await;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(8)) => {}
                }
                let active = { this.state.lock().await.peer_base_url.is_some() };
                if !active {
                    continue;
                }
                let _ = this.run_sync_once(&registry, &data_store, None).await;
            }
        });
    }

    /// Executes one full bidirectional sync cycle (Code Packs + Vault + KV + `${DATA_DIR}` Files).
    pub async fn run_sync_once(
        &self,
        registry: &PluginRegistry,
        data_store: &PluginDataStore,
        plugin_filter: Option<&BTreeSet<String>>,
    ) -> Result<PeerSyncStatusSnapshot, String> {
        let _guard = self.sync_lock.lock().await;
        let (peer_url, peer_token) = {
            let st = self.state.lock().await;
            match st.peer_base_url.clone() {
                Some(u) => (u, st.peer_device_token.clone()),
                None => return Ok(st.status.clone()),
            }
        };

        let result = self
            .run_sync_inner(registry, data_store, &peer_url, peer_token.as_deref(), plugin_filter)
            .await;

        let mut st = self.state.lock().await;
        match result {
            Ok(summary) => {
                st.status.active = st.peer_base_url.is_some();
                st.status.last_sync_at = Some(Utc::now().to_rfc3339());
                st.status.last_error = None;
                st.status.plugins_synced = summary.plugins_synced;
                st.status.credentials_applied = summary.credentials_applied;
                st.status.credentials_pushed = summary.credentials_pushed;
                st.status.kv_applied = summary.kv_applied;
                st.status.kv_pushed = summary.kv_pushed;
                st.status.files_synced = summary.files_synced;
                Ok(st.status.clone())
            }
            Err(err) => {
                st.status.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    fn with_peer_auth(
        req: reqwest::RequestBuilder,
        peer_token: Option<&str>,
    ) -> reqwest::RequestBuilder {
        if let Some(tok) = peer_token.map(str::trim).filter(|s| !s.is_empty()) {
            req.header("authorization", format!("Bearer {tok}"))
                .header("x-astmora-device-token", tok)
        } else {
            req
        }
    }

    async fn run_sync_inner(
        &self,
        registry: &PluginRegistry,
        data_store: &PluginDataStore,
        peer_url: &str,
        peer_token: Option<&str>,
        plugin_filter: Option<&BTreeSet<String>>,
    ) -> Result<SyncCycleSummary, String> {
        let mut summary = SyncCycleSummary::default();

        // 1. Fetch Host A plugin catalog
        let catalog_url = format!("{peer_url}/api/plugins/sync/catalog");
        let req = Self::with_peer_auth(
            self.http.get(&catalog_url).header("accept", "application/json"),
            peer_token,
        );
        let resp = req
            .send()
            .await
            .map_err(|e| format!("无法连接主控主机同步目录: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("拉取主控主机插件目录失败 (HTTP {})", resp.status().as_u16()));
        }
        let catalog: SyncCatalogResponse = resp
            .json()
            .await
            .map_err(|e| format!("解析主控主机插件目录失败: {e}"))?;

        let local_catalog = registry.build_sync_catalog(data_store);
        let local_hashes: BTreeMap<String, String> = local_catalog
            .plugins
            .iter()
            .map(|p| (p.id.clone(), p.tree_sha256.clone()))
            .collect();

        // 2. Sync missing or updated plugin code packs (Host A -> Client B, Zero-Trust verified)
        let mut runtime_plugin_ids: Vec<String> = Vec::new();
        for remote in &catalog.plugins {
            if validate_id(&remote.id).is_err() {
                continue;
            }
            if let Some(filter) = plugin_filter {
                if !filter.contains(&remote.id) {
                    continue;
                }
            }
            if !remote.enabled {
                continue;
            }
            if remote.has_runtime {
                runtime_plugin_ids.push(remote.id.clone());
            }

            let local_sha = local_hashes.get(&remote.id).map(String::as_str);
            let needs_pack = local_sha != Some(remote.tree_sha256.as_str());
            if needs_pack {
                if is_rejected_pack_cooled_down(&remote.id, &remote.tree_sha256) {
                    continue;
                }
                let pack_url = format!("{peer_url}/api/plugins/{}/pack", remote.id);
                let mut pack_req = Self::with_peer_auth(
                    self.http.get(&pack_url).header("accept", "application/json"),
                    peer_token,
                );
                if let Some(sha) = local_sha {
                    pack_req = pack_req.header("if-none-match", format!("\"{sha}\""));
                }
                let pack_resp = match pack_req.send().await {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::warn!(plugin_id = %remote.id, error = %e, "fetch peer plugin pack failed");
                        continue;
                    }
                };
                if pack_resp.status() == reqwest::StatusCode::NOT_MODIFIED {
                    continue;
                }
                if !pack_resp.status().is_success() {
                    tracing::warn!(
                        plugin_id = %remote.id,
                        status = pack_resp.status().as_u16(),
                        "peer plugin pack endpoint returned non-success"
                    );
                    continue;
                }
                let Ok(pack) = pack_resp.json::<PluginPackBundle>().await else {
                    tracing::warn!(plugin_id = %remote.id, "failed to decode peer plugin pack JSON");
                    continue;
                };
                match registry.install_synced_plugin_pack(pack).await {
                    Ok(()) => {
                        summary.plugins_synced += 1;
                    }
                    Err(e) => {
                        remember_rejected_pack(&remote.id, &remote.tree_sha256);
                        tracing::warn!(plugin_id = %remote.id, error = %e, "install peer plugin pack failed (backing off 15m for unchanged sha)");
                    }
                }
            } else {
                // Keep enabled state & non-secret config aligned with Host A
                let _ = registry
                    .apply_synced_plugin_state(&remote.id, remote.enabled, &remote.config_values)
                    .await;
            }
        }

        // 3. Bidirectional Credential Vault sync (Host A <-> Client B, re-encrypted per node)
        let local_creds = registry
            .credentials()
            .export_sync_records(None)
            .map_err(|e| format!("导出本机凭证同步记录失败: {e}"))?;
        let cred_url = format!("{peer_url}/api/plugins/sync/credentials");
        let cred_req = Self::with_peer_auth(
            self.http
                .post(&cred_url)
                .header("accept", "application/json")
                .json(&CredentialSyncExchangeRequest {
                    since: None,
                    records: local_creds,
                }),
            peer_token,
        );
        if let Ok(cred_resp) = cred_req.send().await {
            if cred_resp.status().is_success() {
                if let Ok(parsed) = cred_resp.json::<CredentialSyncExchangeResponse>().await {
                    summary.credentials_pushed = parsed.merged.applied + parsed.merged.deleted;
                    if let Ok(local_merged) = registry
                        .credentials()
                        .merge_sync_records(&parsed.records)
                    {
                        summary.credentials_applied = local_merged.applied + local_merged.deleted;
                        if summary.credentials_applied > 0 {
                            registry.event_bus().publish(
                                "plugin.credentials_changed",
                                "system",
                                json!({
                                    "action": "sync",
                                    "applied": local_merged.applied,
                                    "deleted": local_merged.deleted,
                                }),
                            );
                        }
                    }
                }
            }
        }

        // 4. Bidirectional Plugin KV (`plugin_kv`) sync (Host A <-> Client B)
        let local_kvs = data_store
            .export_sync_entries(None)
            .map_err(|e| format!("导出本机 KV 同步记录失败: {e}"))?;
        let kv_url = format!("{peer_url}/api/plugins/sync/kv");
        let kv_req = Self::with_peer_auth(
            self.http
                .post(&kv_url)
                .header("accept", "application/json")
                .json(&KvSyncExchangeRequest {
                    since: None,
                    entries: local_kvs,
                }),
            peer_token,
        );
        if let Ok(kv_resp) = kv_req.send().await {
            if kv_resp.status().is_success() {
                if let Ok(parsed) = kv_resp.json::<KvSyncExchangeResponse>().await {
                    summary.kv_pushed = parsed.merged.applied + parsed.merged.deleted;
                    if let Ok((local_merged, touched_plugins)) =
                        data_store.merge_sync_entries(&parsed.entries)
                    {
                        summary.kv_applied = local_merged.applied + local_merged.deleted;
                        for pid in touched_plugins {
                            registry.event_bus().publish(
                                "plugin.data_changed",
                                &pid,
                                json!({ "action": "sync" }),
                            );
                        }
                    }
                }
            }
        }

        // 5. Bidirectional `${DATA_DIR}` file sync for runtime plugins:
        // Prefer unified `FS Sync v1` (Manifest diff + tombstones + conflict copies + resumable
        // large-file xfer, excluding raw SQLite files); gracefully fall back to legacy endpoint
        // only when talking to an older peer that lacks `/api/sync/v1/fs/*`.
        let fs_engine = self.fs_sync.lock().ok().and_then(|g| g.clone());
        for pid in &runtime_plugin_ids {
            if validate_id(pid).is_err() {
                continue;
            }
            if let Some(ref fs) = fs_engine {
                let scope = format!("plugin_data:{pid}");
                match fs
                    .sync_scope_with_peer(&self.http, peer_url, peer_token, &scope, "local-client")
                    .await
                {
                    Ok(touched) => {
                        summary.files_synced += touched;
                        if touched > 0 {
                            registry.event_bus().publish(
                                "plugin.data_changed",
                                pid,
                                json!({ "action": "fs_sync_v1", "applied": touched }),
                            );
                        }
                        continue;
                    }
                    Err(err) if !err.contains("HTTP 404") => {
                        // Peer supports FS Sync v1 or transient error; avoid unsafe legacy fallback.
                        tracing::debug!(plugin = %pid, %err, "FS Sync v1 skipped/failed for plugin_data");
                        continue;
                    }
                    Err(_) => {}
                }
            }
            let local_dir = registry.plugin_data_dir(pid);
            let local_files = export_plugin_data_files(&local_dir, true).unwrap_or_default();
            let files_url = format!("{peer_url}/api/plugins/sync/files/{pid}");
            let f_req = Self::with_peer_auth(
                self.http
                    .post(&files_url)
                    .header("accept", "application/json")
                    .json(&PluginDataFilesSyncRequest { files: local_files }),
                peer_token,
            );
            if let Ok(f_resp) = f_req.send().await {
                if f_resp.status().is_success() {
                    if let Ok(parsed) = f_resp.json::<PluginDataFilesSyncResponse>().await {
                        if let Ok((applied, _)) = merge_plugin_data_files(&local_dir, &parsed.files) {
                            summary.files_synced += applied + parsed.applied;
                            if applied > 0 {
                                registry.event_bus().publish(
                                    "plugin.data_changed",
                                    pid,
                                    json!({ "action": "files_sync", "applied": applied }),
                                );
                            }
                        }
                    }
                }
            }
        }

        Ok(summary)
    }
}

#[derive(Default)]
struct SyncCycleSummary {
    plugins_synced: usize,
    credentials_applied: usize,
    credentials_pushed: usize,
    kv_applied: usize,
    kv_pushed: usize,
    files_synced: usize,
}

fn validate_pack_rel_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err(format!("非法的插件包内路径 `{raw}`"));
    }
    let mut clean = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || IGNORED_TREE_NAMES.contains(&seg) {
            return Err(format!("插件包内路径 `{raw}` 包含非法段"));
        }
        clean.push(seg);
    }
    Ok(clean.join("/"))
}

/// Exports a full read-only plugin code pack from disk with canonical `tree_sha256`.
pub fn export_plugin_pack(
    plugin_dir: &Path,
    id: &str,
    version: &str,
    enabled: bool,
    config_values: BTreeMap<String, Value>,
) -> Result<PluginPackBundle, String> {
    validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
    let tree_sha256 = compute_tree_sha256(plugin_dir)
        .map_err(|e| format!("计算插件 `{id}` tree_sha256 失败: {e}"))?;

    let mut rel_files: Vec<(String, PathBuf)> = Vec::new();
    collect_regular_files(plugin_dir, plugin_dir, &mut rel_files)?;
    rel_files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    if rel_files.len() > MAX_PACK_FILES {
        return Err(format!("插件 `{id}` 文件数超过 {MAX_PACK_FILES} 上限"));
    }

    let mut total_bytes: usize = 0;
    let mut files = Vec::with_capacity(rel_files.len());
    for (rel, path) in rel_files {
        let bytes = std::fs::read(&path)
            .map_err(|e| format!("读取插件文件 `{rel}` 失败: {e}"))?;
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_PACK_TOTAL_BYTES {
            return Err(format!("插件 `{id}` 总代码体积超过 48 MB 同步上限"));
        }
        let mut h = Sha256::new();
        h.update(&bytes);
        let sha256 = format!("{:x}", h.finalize());
        let content_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        files.push(PluginPackFile {
            path: rel,
            content_b64,
            sha256,
            size_bytes: bytes.len(),
        });
    }

    Ok(PluginPackBundle {
        id: id.to_owned(),
        version: version.to_owned(),
        tree_sha256,
        enabled,
        config_values,
        files,
    })
}

/// Extracts, verifies `tree_sha256`, runs Zero-Trust `static_scan_pack`, and atomically
/// installs a peer-synced plugin pack into `dest_plugins_root/<id>`.
pub fn install_plugin_pack_verified(
    bundle: &PluginPackBundle,
    dest_plugins_root: &Path,
) -> Result<PathBuf, String> {
    validate_id(&bundle.id).map_err(|e| format!("无效插件 ID: {e}"))?;
    if bundle.files.is_empty() || bundle.files.len() > MAX_PACK_FILES {
        return Err(format!("插件包 `{}` 文件数量异常", bundle.id));
    }
    std::fs::create_dir_all(dest_plugins_root)
        .map_err(|e| format!("创建插件安装目录失败: {e}"))?;

    let stage_dir = dest_plugins_root.join(format!(
        ".sync-stage-{}-{}",
        bundle.id,
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("创建插件同步临时目录失败: {e}"))?;

    let write_res: Result<(), String> = (|| {
        let mut total_bytes = 0usize;
        for f in &bundle.files {
            let rel = validate_pack_rel_path(&f.path)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(f.content_b64.trim())
                .map_err(|e| format!("解码插件文件 `{rel}` 失败: {e}"))?;
            total_bytes = total_bytes.saturating_add(bytes.len());
            if total_bytes > MAX_PACK_TOTAL_BYTES {
                return Err("插件包解码体积超过 48 MB 上限".to_owned());
            }
            let mut h = Sha256::new();
            h.update(&bytes);
            let actual_sha = format!("{:x}", h.finalize());
            if !actual_sha.eq_ignore_ascii_case(f.sha256.trim()) {
                return Err(format!("插件文件 `{rel}` SHA-256 校验失败"));
            }
            let out_path = stage_dir.join(&rel);
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建插件子目录失败: {e}"))?;
            }
            std::fs::write(&out_path, &bytes)
                .map_err(|e| format!("写入插件文件 `{rel}` 失败: {e}"))?;
        }

        // Verify canonical tree_sha256 matches Host A bit-for-bit
        let actual_tree = compute_tree_sha256(&stage_dir)
            .map_err(|e| format!("校验插件树哈希失败: {e}"))?;
        if !actual_tree.eq_ignore_ascii_case(bundle.tree_sha256.trim()) {
            return Err(format!(
                "插件 `{}` tree_sha256 校验失败（期望 {}，实际 {actual_tree}）",
                bundle.id, bundle.tree_sha256
            ));
        }

        // Zero-Trust static security scan before activating on Client B
        let scan = static_scan_pack(&stage_dir)
            .map_err(|e| format!("插件 `{}` 安全扫描失败: {e}", bundle.id))?;
        if !scan.passed {
            let summary = scan
                .findings
                .iter()
                .take(3)
                .map(|f| format!("{}: {}", f.rule, f.detail))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!("插件 `{}` 未通过零信任静态安全扫描：{summary}", bundle.id));
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(err);
    }

    let dest = dest_plugins_root.join(&bundle.id);
    let backup = dest_plugins_root.join(format!(
        ".sync-bak-{}-{}",
        bundle.id,
        uuid::Uuid::new_v4().simple()
    ));
    let had_prev = dest.exists();
    if had_prev {
        std::fs::rename(&dest, &backup)
            .map_err(|e| {
                let _ = std::fs::remove_dir_all(&stage_dir);
                format!("备份旧版插件目录失败: {e}")
            })?;
    }
    if let Err(e) = std::fs::rename(&stage_dir, &dest) {
        if had_prev {
            let _ = std::fs::rename(&backup, &dest);
        }
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(format!("原子替换插件目录失败: {e}"));
    }
    if had_prev {
        let _ = std::fs::remove_dir_all(&backup);
    }
    Ok(dest)
}

fn collect_regular_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir).map_err(|e| format!("遍历目录失败: {e}"))? {
        let entry = entry.map_err(|e| format!("读取目录项失败: {e}"))?;
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if IGNORED_TREE_NAMES.contains(&name_str.as_ref()) {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("读取文件元数据失败: {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("插件目录禁止符号链接: {}", path.display()));
        }
        if meta.is_dir() {
            collect_regular_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| format!("计算相对路径失败: {e}"))?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((rel, path));
        }
    }
    Ok(())
}

fn is_transient_data_file(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.ends_with("-wal")
        || lower.ends_with("-shm")
        || lower.ends_with("-journal")
        || lower.ends_with(".tmp")
        || lower.contains("/.tmp")
}

fn checkpoint_sqlite_if_needed(path: &Path) {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "db" | "sqlite" | "sqlite3") {
        if let Ok(conn) = rusqlite::Connection::open(path) {
            let _ = conn.execute_batch("PRAGMA busy_timeout = 1000; PRAGMA wal_checkpoint(PASSIVE);");
        }
    }
}

fn file_mtime_ms(path: &Path) -> i64 {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Exports regular files under `<data_dir>/plugin-data/<plugin_id>/` for bidirectional sync.
pub fn export_plugin_data_files(
    plugin_data_dir: &Path,
    include_content: bool,
) -> Result<Vec<PluginDataFileEntry>, String> {
    if !plugin_data_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut rel_files = Vec::new();
    collect_regular_files(plugin_data_dir, plugin_data_dir, &mut rel_files)?;
    rel_files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    let mut out = Vec::new();
    let mut total_bytes = 0usize;
    for (rel, path) in rel_files {
        if is_transient_data_file(&rel) {
            continue;
        }
        if out.len() >= MAX_DATA_DIR_FILES {
            break;
        }
        checkpoint_sqlite_if_needed(&path);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if total_bytes.saturating_add(bytes.len()) > MAX_DATA_DIR_TOTAL_BYTES {
            continue;
        }
        total_bytes = total_bytes.saturating_add(bytes.len());
        let mut h = Sha256::new();
        h.update(&bytes);
        let sha256 = format!("{:x}", h.finalize());
        let mtime_ms = file_mtime_ms(&path);
        let content_b64 = if include_content {
            Some(base64::engine::general_purpose::STANDARD.encode(&bytes))
        } else {
            None
        };
        out.push(PluginDataFileEntry {
            path: rel,
            sha256,
            size_bytes: bytes.len() as u64,
            mtime_ms,
            content_b64,
        });
    }
    Ok(out)
}

/// Bidirectional LWW merge for plugin `${DATA_DIR}` files (newer `mtime_ms` wins when `sha256` differs).
/// Returns `(applied_count, files_to_send_back_to_peer)`.
pub fn merge_plugin_data_files(
    plugin_data_dir: &Path,
    incoming: &[PluginDataFileEntry],
) -> Result<(usize, Vec<PluginDataFileEntry>), String> {
    std::fs::create_dir_all(plugin_data_dir)
        .map_err(|e| format!("创建插件数据目录失败: {e}"))?;

    let local_before = export_plugin_data_files(plugin_data_dir, false)?;
    let local_map: BTreeMap<String, PluginDataFileEntry> = local_before
        .into_iter()
        .map(|f| (f.path.clone(), f))
        .collect();
    let mut incoming_map: BTreeMap<String, &PluginDataFileEntry> = BTreeMap::new();
    let mut applied = 0usize;

    for f in incoming {
        let Ok(rel) = validate_pack_rel_path(&f.path) else {
            continue;
        };
        if is_transient_data_file(&rel) {
            continue;
        }
        incoming_map.insert(rel.clone(), f);
        let Some(ref b64) = f.content_b64 else {
            continue;
        };
        let should_apply = match local_map.get(&rel) {
            None => true,
            Some(loc) => loc.sha256 != f.sha256 && f.mtime_ms > loc.mtime_ms,
        };
        if !should_apply {
            continue;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else {
            continue;
        };
        if bytes.len() > MAX_DATA_DIR_TOTAL_BYTES {
            continue;
        }
        let mut h = Sha256::new();
        h.update(&bytes);
        let actual_sha = format!("{:x}", h.finalize());
        if !actual_sha.eq_ignore_ascii_case(f.sha256.trim()) {
            continue;
        }
        let target = plugin_data_dir.join(&rel);
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = plugin_data_dir.join(format!(".tmp-sync-{}", uuid::Uuid::new_v4().simple()));
        if std::fs::write(&tmp, &bytes).is_ok() {
            if std::fs::rename(&tmp, &target).is_ok() {
                applied += 1;
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }

    // Export files that are newer locally or missing on peer so peer receives updates in one round-trip
    let local_after = export_plugin_data_files(plugin_data_dir, true)?;
    let to_return = local_after
        .into_iter()
        .filter(|loc| match incoming_map.get(&loc.path) {
            None => true,
            Some(rem) => loc.sha256 != rem.sha256 && loc.mtime_ms >= rem.mtime_ms,
        })
        .collect();

    Ok((applied, to_return))
}
