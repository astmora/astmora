//! Shared runtime state for the native embedded AI Gateway inside `astmora-hub`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::gateway::{
    accounts::AccountStore,
    config::GatewayEngineConfig,
    oauth::OauthLogin,
    pricing::BillingLedgerHook,
    quota::QuotaCache,
    quota_alert::QuotaGuard,
    router::{Health, RequestLog},
    store::Store,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventLevel {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct SystemEvent {
    pub id: u64,
    pub ts_ms: u64,
    pub level: EventLevel,
    pub kind: String,
    pub title: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
}

/// Lightweight ring buffer of gateway operational events (model refreshes, quota transitions).
pub struct EventLog {
    cap: usize,
    seq: AtomicU64,
    inner: RwLock<VecDeque<SystemEvent>>,
}

impl EventLog {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            seq: AtomicU64::new(1),
            inner: RwLock::new(VecDeque::with_capacity(cap.max(1))),
        }
    }

    pub fn push(
        &self,
        level: EventLevel,
        kind: impl Into<String>,
        title: impl Into<String>,
        detail: impl Into<String>,
        target: Option<&str>,
        meta: Option<serde_json::Value>,
    ) {
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let event = SystemEvent {
            id: self.seq.fetch_add(1, Ordering::Relaxed),
            ts_ms,
            level,
            kind: kind.into(),
            title: title.into(),
            detail: detail.into(),
            target: target.map(str::to_string),
            meta,
        };
        let mut queue = self.inner.write().unwrap();
        if queue.len() >= self.cap {
            queue.pop_front();
        }
        queue.push_back(event);
    }

    pub fn recent(&self, n: usize) -> Vec<SystemEvent> {
        let queue = self.inner.read().unwrap();
        queue.iter().rev().take(n).cloned().collect()
    }
}

/// Single-flight coordinator for upstream `/v1/models` discovery refreshes.
#[derive(Default)]
pub struct ModelRefreshState {
    scan_lock: tokio::sync::Mutex<()>,
    last_scan_at: RwLock<Option<Instant>>,
    last_scan_unix: AtomicI64,
    last_change_unix: AtomicI64,
}

impl ModelRefreshState {
    pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.scan_lock.lock().await
    }

    pub fn is_fresh(&self, min_age: Duration) -> bool {
        self.last_scan_at
            .read()
            .unwrap()
            .is_some_and(|at| at.elapsed() < min_age)
    }

    pub fn record_scan(&self, changed: bool) {
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        *self.last_scan_at.write().unwrap() = Some(Instant::now());
        self.last_scan_unix.store(now_unix, Ordering::Relaxed);
        if changed {
            self.last_change_unix.store(now_unix, Ordering::Relaxed);
        }
    }

    pub fn last_scan_unix(&self) -> Option<i64> {
        let v = self.last_scan_unix.load(Ordering::Relaxed);
        (v > 0).then_some(v)
    }

    pub fn last_change_unix(&self) -> Option<i64> {
        let v = self.last_change_unix.load(Ordering::Relaxed);
        (v > 0).then_some(v)
    }
}

#[derive(Clone)]
pub struct GatewayState {
    pub cfg: Arc<RwLock<GatewayEngineConfig>>,
    /// Stable secret derived from Hub's persisted signing key, used to AES-256-GCM seal
    /// provisioned per-account gateway API keys inside `astmora-hub.db`.
    pub key_seal_secret: String,
    pub health: Arc<Health>,
    pub log: Arc<RequestLog>,
    pub store: Arc<Store>,
    pub client: reqwest::Client,
    pub accounts: Arc<AccountStore>,
    pub oauth: Arc<OauthLogin>,
    pub model_refresh: Arc<ModelRefreshState>,
    pub events: Arc<EventLog>,
    /// Upstream quota cache (60s ok / 10s error).
    pub quotas: Arc<QuotaCache>,
    /// Quota transition alert deduplicator.
    pub quota_guard: Arc<QuotaGuard>,
    /// Direct in-process Hub Credits ledger hook.
    pub billing_hook: Option<Arc<dyn BillingLedgerHook>>,
}
