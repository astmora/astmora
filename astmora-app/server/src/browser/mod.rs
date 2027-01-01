#![allow(unused_imports)]

pub mod cdp;
mod actions;
mod bridge;
mod cdp_loop;
mod helpers;
mod tools;
mod tools_helpers;
mod types;
#[cfg(test)]
mod tests;

pub use helpers::detect_high_risk_action;
pub use types::{
    normalize_browser_agent_id, profile_dir_for_agent, ActionRect, AgentActionEvent, BackendMode,
    BackendState, BrowserLeaseMode, BrowserTabLease, BrowserTabSummary, ConsoleLogEntry,
    ControlMode, ControlState, NetworkLogEntry, PolicyMode, StreamEvent, TelemetrySummary,
    ViewportState, DEFAULT_BROWSER_AGENT_ID,
};

use helpers::*;
use tools::BrowserToolProvider;
use types::*;

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, RwLock,
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::body::Bytes;
use base64::Engine as _;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex as AsyncMutex};

use crate::{
    domain::{host_matches_allowlist, AgentConfig, CredentialStore, SessionKind, HUB_AGENT_ID},
    llm::{ImageAttachment, ToolDefinition},
    runtime::{
        BroadcastEvent, Runtime, RuntimeEvent, ToolContext, ToolExecutionOutput, ToolProvider,
        ToolSafetyClass,
    },
};

use self::cdp::{
    inspect_element_js, map_key_combo, page_snapshot_js, resolve_cdp_ws_url,
    split_text_pseudo_selector_js, CdpClient, CdpEvent, ManagedChrome,
};

#[derive(Clone)]
pub struct BrowserManager {
    pool: Arc<BrowserPool>,
    inner: Arc<BrowserManagerInner>,
}

impl BrowserManager {
    pub fn new(data_dir: PathBuf) -> Self {
        let (idle_timeout_secs, max_active_instances) = read_browser_limits_from_env();
        Self::with_limits(data_dir, idle_timeout_secs, max_active_instances)
    }

    pub fn with_limits(
        data_dir: PathBuf,
        idle_timeout_secs: u64,
        max_active_instances: usize,
    ) -> Self {
        let default_agent = DEFAULT_BROWSER_AGENT_ID.to_owned();
        let default_origin = "http://127.0.0.1:8000".to_owned();
        let default_inner = Arc::new(BrowserManagerInner::new(
            default_agent.clone(),
            profile_dir_for_agent(&data_dir, &default_agent),
            default_origin.clone(),
            None,
        ));
        let mut slots = HashMap::new();
        slots.insert(default_agent, default_inner.clone());
        let (global_events_tx, _) = broadcast::channel(STREAM_CHANNEL_CAPACITY);
        let pool = Arc::new(BrowserPool {
            data_dir,
            server_origin: RwLock::new(default_origin),
            credentials: RwLock::new(None),
            slots: Mutex::new(slots),
            leases: Mutex::new(HashMap::new()),
            pending_approvals: Mutex::new(HashMap::new()),
            action_seq: AtomicU64::new(1),
            global_events_tx,
            reaper_started: AtomicBool::new(false),
            idle_timeout_secs: AtomicU64::new(idle_timeout_secs.max(1)),
            max_active_instances: AtomicUsize::new(max_active_instances.clamp(1, 16)),
        });
        Self {
            pool,
            inner: default_inner,
        }
    }

    /// Returns a `BrowserManager` handle scoped to a specific agent's isolated browser slot
    /// (dedicated profile directory, tabs, cookies, control/policy state, and native bridge).
    pub fn for_agent(&self, agent_id: Option<&str>) -> Self {
        let normalized = normalize_browser_agent_id(agent_id);
        if normalized == self.inner.agent_id {
            self.inner.touch();
            self.ensure_reaper_started();
            return self.clone();
        }
        let inner = {
            let mut slots = self.pool.slots.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = slots.get(&normalized) {
                existing.touch();
                existing.clone()
            } else {
                let origin = self
                    .pool
                    .server_origin
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| "http://127.0.0.1:8000".to_owned());
                let creds = self.pool.credentials.read().ok().and_then(|g| g.clone());
                let created = Arc::new(BrowserManagerInner::new(
                    normalized.clone(),
                    profile_dir_for_agent(&self.pool.data_dir, &normalized),
                    origin,
                    creds,
                ));
                slots.insert(normalized, created.clone());
                created
            }
        };
        self.ensure_reaper_started();
        Self {
            pool: self.pool.clone(),
            inner,
        }
    }

    pub fn agent_id(&self) -> &str {
        &self.inner.agent_id
    }

    pub fn profile_dir(&self) -> &Path {
        &self.inner.profile_dir
    }

    pub fn touch(&self) {
        self.inner.touch();
    }

    /// Subscribes to cross-agent `AgentOpened` events (used by the `/ws` workbench bridge).
    pub fn subscribe_global_events(&self) -> broadcast::Receiver<StreamEvent> {
        self.pool.global_events_tx.subscribe()
    }

    pub(super) fn emit_agent_opened(&self, url: String, title: String) {
        let ev = StreamEvent::AgentOpened {
            agent_id: self.inner.agent_id.clone(),
            url,
            title,
        };
        let _ = self.inner.stream_tx.send(ev.clone());
        let _ = self.pool.global_events_tx.send(ev);
    }

    pub(super) fn ensure_reaper_started(&self) {
        if self.pool.reaper_started.load(Ordering::Acquire) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self
            .pool
            .reaper_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let weak_pool = Arc::downgrade(&self.pool);
        handle.spawn(async move {
            let mut ticker =
                tokio::time::interval(Duration::from_secs(BROWSER_REAPER_INTERVAL_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate tick at t=0.
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let Some(pool) = weak_pool.upgrade() else {
                    break;
                };
                reap_idle_pool_slots(&pool).await;
            }
        });
    }

    /// Runs a single idle-reap pass across all slots in this pool (closes idle managed Chrome
    /// processes while keeping their persistent profile directories intact on disk).
    pub async fn reap_idle_slots_once(&self) -> usize {
        reap_idle_pool_slots(&self.pool).await
    }

    /// Enforces `max_active_instances` before launching a new managed Chromium by evicting
    /// the least-recently-used idle managed Chrome slot(s), preserving their profile directories.
    pub(super) async fn evict_lru_chrome_if_needed(&self) {
        let max_instances = self
            .pool
            .max_active_instances
            .load(Ordering::Relaxed)
            .max(1);
        let candidates: Vec<Arc<BrowserManagerInner>> = {
            let slots = self.pool.slots.lock().unwrap_or_else(|e| e.into_inner());
            slots
                .values()
                .filter(|s| s.agent_id != self.inner.agent_id)
                .cloned()
                .collect()
        };
        let mut active: Vec<(bool, i64, Arc<BrowserManagerInner>)> = Vec::new();
        for slot in candidates {
            let is_running = match slot.managed_chrome.try_lock() {
                Ok(guard) => guard.is_some(),
                // Currently mid-launch/stop: count as active but skip evicting it mid-flight.
                Err(_) => false,
            };
            if is_running {
                let has_viewers = slot.stream_subscribers.load(Ordering::SeqCst) > 0;
                let last_used = slot.last_used_ms.load(Ordering::Relaxed);
                active.push((has_viewers, last_used, slot));
            }
        }
        if active.len() < max_instances {
            return;
        }
        // Evict slots without active stream viewers first, then oldest `last_used_ms`.
        active.sort_by_key(|(has_viewers, last_used, _)| (*has_viewers, *last_used));
        let to_evict = active.len() + 1 - max_instances;
        for (_, _, victim) in active.into_iter().take(to_evict) {
            tracing::info!(
                evicted_agent = %victim.agent_id,
                requester_agent = %self.inner.agent_id,
                max_active_instances = max_instances,
                "evicting LRU managed browser instance (profile persisted on disk)"
            );
            let _ = stop_slot_chrome(&victim).await;
        }
    }

    /// Returns observability metadata for all active slots and persisted on-disk agent profiles.
    pub fn list_profiles(&self) -> Value {
        let now_ms = Utc::now().timestamp_millis();
        let idle_timeout_secs = self.pool.idle_timeout_secs.load(Ordering::Relaxed);
        let max_active_instances = self.pool.max_active_instances.load(Ordering::Relaxed);

        let slot_snapshot: Vec<Arc<BrowserManagerInner>> = {
            let slots = self.pool.slots.lock().unwrap_or_else(|e| e.into_inner());
            slots.values().cloned().collect()
        };

        let mut by_agent: BTreeMap<String, Value> = BTreeMap::new();
        let mut running_count = 0usize;

        for slot in slot_snapshot {
            let chrome_running = slot
                .managed_chrome
                .try_lock()
                .map(|g| g.is_some())
                .unwrap_or(true);
            if chrome_running {
                running_count += 1;
            }
            let (cdp_connected, tab_count, control_mode, policy_mode, backend_mode) = {
                let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                let non_blank = st
                    .tabs
                    .iter()
                    .filter(|t| !t.url.is_empty() && t.url != "about:blank")
                    .count();
                (
                    st.backend.connected,
                    non_blank,
                    st.control.mode,
                    st.policy,
                    st.backend.mode,
                )
            };
            let native_bridge_connected = slot.has_native_bridge();
            let last_used = slot.last_used_ms.load(Ordering::Relaxed);
            let idle_secs = ((now_ms - last_used).max(0) / 1000) as u64;
            by_agent.insert(
                slot.agent_id.clone(),
                json!({
                    "agent_id": slot.agent_id,
                    "profile_dir": slot.profile_dir.to_string_lossy(),
                    "profile_exists_on_disk": slot.profile_dir.exists(),
                    "in_memory": true,
                    "chrome_running": chrome_running,
                    "cdp_connected": cdp_connected,
                    "native_bridge_connected": native_bridge_connected,
                    "stream_subscribers": slot.stream_subscribers.load(Ordering::SeqCst),
                    "tab_count": tab_count,
                    "backend_mode": backend_mode,
                    "control_mode": control_mode,
                    "policy_mode": policy_mode,
                    "last_used_ms": last_used,
                    "idle_secs": idle_secs,
                }),
            );
        }

        // Also surface persisted profile directories on disk that haven't been loaded into RAM yet.
        let profiles_root = self.pool.data_dir.join("browser-profiles");
        if let Ok(entries) = std::fs::read_dir(&profiles_root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let normalized = normalize_browser_agent_id(Some(name));
                by_agent.entry(normalized.clone()).or_insert_with(|| {
                    json!({
                        "agent_id": normalized,
                        "profile_dir": path.to_string_lossy(),
                        "profile_exists_on_disk": true,
                        "in_memory": false,
                        "chrome_running": false,
                        "cdp_connected": false,
                        "native_bridge_connected": false,
                        "stream_subscribers": 0,
                        "tab_count": 0,
                        "backend_mode": BackendMode::Managed,
                        "control_mode": ControlMode::Agent,
                        "policy_mode": PolicyMode::Auto,
                        "last_used_ms": Value::Null,
                        "idle_secs": Value::Null,
                    })
                });
            }
        }

        let profiles: Vec<Value> = by_agent.into_values().collect();
        json!({
            "ok": true,
            "default_agent_id": DEFAULT_BROWSER_AGENT_ID,
            "running_instances": running_count,
            "max_active_instances": max_active_instances,
            "idle_timeout_secs": idle_timeout_secs,
            "profiles": profiles,
        })
    }

    pub fn set_server_origin(&self, origin: String) {
        let clean = origin.trim_end_matches('/').to_owned();
        if !clean.is_empty() {
            if let Ok(mut guard) = self.pool.server_origin.write() {
                *guard = clean.clone();
            }
            let slots: Vec<Arc<BrowserManagerInner>> = {
                self.pool
                    .slots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .cloned()
                    .collect()
            };
            for slot in slots {
                if let Ok(mut guard) = slot.server_origin.write() {
                    *guard = clean.clone();
                }
            }
        }
    }

    pub fn set_credentials(&self, store: CredentialStore) {
        if let Ok(mut guard) = self.pool.credentials.write() {
            *guard = Some(store.clone());
        }
        let slots: Vec<Arc<BrowserManagerInner>> = {
            self.pool
                .slots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .cloned()
                .collect()
        };
        for slot in slots {
            if let Ok(mut guard) = slot.credentials.write() {
                *guard = Some(store.clone());
            }
        }
    }

    pub fn credentials(&self) -> Option<CredentialStore> {
        self.inner.credentials.read().ok().and_then(|g| g.clone())
    }

    pub fn server_origin(&self) -> String {
        self.inner
            .server_origin
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "http://127.0.0.1:8000".to_owned())
    }

    pub fn subscribe_stream(&self) -> broadcast::Receiver<StreamEvent> {
        self.inner.stream_tx.subscribe()
    }

    pub fn register_stream_subscriber(&self) -> usize {
        self.inner.touch();
        self.inner.stream_subscribers.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn unregister_stream_subscriber(&self) -> usize {
        let prev = self
            .inner
            .stream_subscribers
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v.saturating_sub(1))
            })
            .unwrap_or(0);
        prev.saturating_sub(1)
    }

    pub fn subscriber_count(&self) -> usize {
        self.inner.stream_subscribers.load(Ordering::SeqCst)
    }

    pub fn last_frame(&self) -> Option<Bytes> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_frame
            .clone()
    }

    pub fn current_viewport(&self) -> ViewportState {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .viewport
            .clone()
    }

    pub fn max_screencast_dpr(&self) -> f64 {
        if self.has_native_bridge() {
            return MANAGED_CHROMIUM_MAX_DPR;
        }
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.backend.mode == BackendMode::Managed {
            MANAGED_CHROMIUM_MAX_DPR
        } else {
            EXTERNAL_CHROMIUM_MAX_DPR
        }
    }

    pub(in crate::browser) fn effective_screencast_format(&self) -> ScreencastFormat {
        if let Ok(raw) = std::env::var("ASTMORA_BROWSER_STREAM_FORMAT") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return parse_screencast_format(Some(trimmed));
            }
        }
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.stream_format_override.unwrap_or(ScreencastFormat::Png)
    }

    /// Applies an initial or runtime client stream format preference (`jpeg`/`png` + optional quality)
    /// before or during screencast streaming. Returns `true` if the override changed.
    pub fn apply_client_stream_format(&self, format: Option<&str>, quality: Option<u64>) -> bool {
        let Some(fmt) = parse_client_screencast_format(format, quality) else {
            return false;
        };
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.stream_format_override;
        st.stream_format_override = Some(fmt);
        prev != Some(fmt)
    }

    /// Records the observed WebSocket write duration of a screencast binary frame so CDP
    /// `Page.screencastFrameAck` pacing can adapt smoothly to remote WAN/Mesh throughput.
    pub fn note_stream_frame_sent(&self, elapsed_ms: u64) {
        let now_ms = Utc::now().timestamp_millis().max(0) as u64;
        let prev_at = self
            .inner
            .last_frame_send_at_ms
            .swap(now_ms, Ordering::Relaxed);
        let prev = self.inner.last_frame_send_ms.load(Ordering::Relaxed);
        let next = if prev_at == 0 || now_ms.saturating_sub(prev_at) > 1500 {
            elapsed_ms
        } else {
            (prev.saturating_add(elapsed_ms)) / 2
        };
        self.inner.last_frame_send_ms.store(next, Ordering::Relaxed);
    }

    pub(super) fn recent_frame_send_ms(&self) -> u64 {
        let now_ms = Utc::now().timestamp_millis().max(0) as u64;
        let last_at = self.inner.last_frame_send_at_ms.load(Ordering::Relaxed);
        if last_at == 0 || now_ms.saturating_sub(last_at) > 1500 {
            return 0;
        }
        self.inner.last_frame_send_ms.load(Ordering::Relaxed)
    }

    pub(super) fn screencast_ack_delay_ms(&self) -> u64 {
        let send_ms = self.recent_frame_send_ms();
        if send_ms <= 25 {
            0
        } else {
            (send_ms / 2).clamp(15, 220)
        }
    }

    pub fn current_control(&self) -> ControlState {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .control
            .clone()
    }

    pub fn current_telemetry(&self) -> TelemetrySummary {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        active_tab_ref(&st)
            .map(TabState::telemetry)
            .unwrap_or_default()
    }

    /// Graceful shutdown: close CDP WS and kill ALL managed headless Chromium children cleanly.
    pub async fn shutdown(&self) {
        let slots: Vec<Arc<BrowserManagerInner>> = {
            self.pool
                .slots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .cloned()
                .collect()
        };
        for slot in slots {
            let _ = stop_slot_chrome(&slot).await;
        }
    }

    /// Subscribes to `astmora-core` Runtime events so whenever any Agent calls `workbench_browser`,
    /// the target page is automatically opened inside that agent's isolated Chromium CDP instance.
    pub fn spawn_runtime_observer(&self, runtime: &Runtime) -> tokio::task::JoinHandle<()> {
        self.ensure_reaper_started();
        let mgr = self.clone();
        let mut rx = runtime.subscribe_events();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(BroadcastEvent {
                        agent_id,
                        event: RuntimeEvent::BrowserOpen { url, .. },
                    }) => {
                        let scoped = mgr.for_agent(Some(&agent_id));
                        // When a Desktop Native WebView bridge is attached for this agent,
                        // the main desktop UI handles `astmora:browser-open` natively without spawning headless Chrome.
                        if scoped.has_native_bridge() {
                            continue;
                        }
                        let resolved = scoped.resolve_for_chromium(&url);
                        if let Err(err) = scoped.open_url(&resolved, true).await {
                            tracing::warn!(%err, agent_id = %agent_id, url = %resolved, "failed to open agent browser URL in CDP");
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    /// Converts relative `/api/preview/...` paths into concrete HTTP URLs reachable by headless Chromium.
    pub fn resolve_for_chromium(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.starts_with("/api/preview/fs/") {
            return format!("{}{}", self.server_origin(), trimmed);
        }
        if let Some(rest) = trimmed.strip_prefix("/api/preview/proxy/") {
            if let Some((port_str, tail)) = rest.split_once('/') {
                if port_str.parse::<u16>().is_ok() {
                    return format!("http://127.0.0.1:{port_str}/{tail}");
                }
            } else if rest.parse::<u16>().is_ok() {
                return format!("http://127.0.0.1:{rest}/");
            }
        }
        trimmed.to_owned()
    }

    /// Returns a JSON snapshot matching `WorkbenchBrowserPane`'s `/api/browser/state` contract.
    pub fn state_snapshot(&self) -> Value {
        if let Some((native_state, _)) = self.native_bridge_snapshot() {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            return json!({
                "ok": true,
                "agent_id": self.inner.agent_id,
                "profile_dir": self.inner.profile_dir.to_string_lossy(),
                "tabs": native_state.get("tabs").cloned().unwrap_or_else(|| json!([])),
                "active": native_state.get("active").cloned().unwrap_or(Value::Null),
                "control": st.control,
                "backend": {
                    "mode": "native",
                    "cdp_url": Value::Null,
                    "connected": true,
                    "max_dpr": MANAGED_CHROMIUM_MAX_DPR,
                },
                "native_bridge_connected": true,
                "policy": { "mode": st.policy },
                "telemetry": native_state
                    .get("telemetry")
                    .cloned()
                    .unwrap_or_else(|| json!(TelemetrySummary::default())),
            });
        }
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let active_id = st.active_target_id.clone();
        let tabs: Vec<BrowserTabSummary> = st
            .tabs
            .iter()
            .filter(|t| !t.url.is_empty() && t.url != "about:blank")
            .map(|t| BrowserTabSummary {
                id: t.target_id.clone(),
                url: t.url.clone(),
                title: t.title.clone(),
                active: active_id.as_deref() == Some(t.target_id.as_str()),
                console_errors: t.console_error_count(),
                network_failed: t.network_failed_count(),
            })
            .collect();
        let active = tabs.iter().find(|t| t.active).cloned();
        let telemetry = active_tab_ref(&st)
            .map(TabState::telemetry)
            .unwrap_or_default();
        let max_dpr = if st.backend.mode == BackendMode::Managed {
            MANAGED_CHROMIUM_MAX_DPR
        } else {
            EXTERNAL_CHROMIUM_MAX_DPR
        };
        json!({
            "ok": true,
            "agent_id": self.inner.agent_id,
            "profile_dir": self.inner.profile_dir.to_string_lossy(),
            "tabs": tabs,
            "active": active,
            "control": st.control,
            "backend": {
                "mode": st.backend.mode,
                "cdp_url": st.backend.cdp_url,
                "connected": st.backend.connected,
                "max_dpr": max_dpr,
                "gpu": st.gpu_mode,
            },
            "native_bridge_connected": false,
            "policy": { "mode": st.policy },
            "telemetry": telemetry,
        })
    }

    /// Ensures Chromium is running (for Managed mode) and CDP WebSocket is connected.

    pub fn tool_provider(&self) -> Arc<dyn ToolProvider> {
        Arc::new(BrowserToolProvider { mgr: self.clone() })
    }
}
