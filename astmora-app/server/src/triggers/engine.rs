//! Trigger Execution Engine:
//! - Background 2s scheduler loop claiming due `schedule` triggers
//! - External inbound webhook authenticator, payload filter, dedup & cooldown guard
//! - Three target action executors: `agent_message`, `system_method`, and `script`
//! - Concurrency control (`skip` | `allow` | `queue`), timeout enforcement, secret redaction,
//!   and failure alerting via `AttentionBus`.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use axum::http::{header, HeaderMap, StatusCode};
use chrono::Utc;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::{io::AsyncWriteExt, process::Command};
use uuid::Uuid;

use astmora_core::{
    domain::{
        format_local_time, redact_secrets_in_text, HotSession, Schedule, SessionEngine,
        SessionKind, SessionStatus, SharedSqlite, MAIN_SESSION_ID,
    },
    runtime::{PermissionMode, Runtime, TurnRequest},
};

use crate::{
    autonomy::{jobs::EnqueueJobInput, AutonomyKernel},
    bus::{AttentionBus, AttentionLevel, NewNotice, ServiceNoticeLevel},
    channels::crypto::{constant_time_eq, hmac_sha256_hex},
    plugins::PluginRegistry,
};

use super::{
    methods::{
        execute_system_method, list_system_builtin_triggers, list_system_methods,
        SystemBuiltinTriggerInfo, SystemMethodSpec,
    },
    AgentMessageActionConfig, ExternalSourceConfig, ScriptActionConfig, SystemMethodActionConfig,
    TriggerActionKind, TriggerConcurrencyPolicy, TriggerRecord, TriggerRunRecord,
    TriggerSourceKind, TriggerStore, TriggerView,
};

const SCHEDULER_TICK_SECS: u64 = 2;
const MAX_SCRIPT_OUTPUT_CHARS: usize = 16 * 1024;
const MAX_SUMMARY_CHARS: usize = 500;
const DEDUP_WINDOW_SECS: u64 = 300;

#[derive(Clone, Debug, Serialize)]
pub struct TriggerSummaryStats {
    pub total: usize,
    pub enabled: usize,
    pub schedule_count: usize,
    pub external_count: usize,
    pub agent_schedule_count: usize,
    pub system_builtin_count: usize,
    pub runs_24h: usize,
    pub failed_24h: usize,
    pub agent_scheduler_active: bool,
    pub runtime_env: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct UnifiedTriggersOverview {
    pub triggers: Vec<TriggerView>,
    pub agent_schedules: Vec<Schedule>,
    pub system_builtins: Vec<SystemBuiltinTriggerInfo>,
    pub system_methods: Vec<SystemMethodSpec>,
    pub summary: TriggerSummaryStats,
}

#[derive(Clone, Debug, Serialize)]
pub struct TriggerFireOutcome {
    pub accepted: bool,
    pub sync: bool,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<TriggerRunRecord>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExternalWebhookOutcome {
    pub status: u16,
    pub body: Value,
}

#[derive(Clone)]
pub struct TriggerEngine {
    inner: Arc<TriggerEngineInner>,
}

struct TriggerEngineInner {
    store: TriggerStore,
    runtime: Runtime,
    autonomy: AutonomyKernel,
    bus: AttentionBus,
    plugins: PluginRegistry,
    workspace_root: PathBuf,
    scheduler_started: AtomicBool,
    active_triggers: Mutex<HashSet<String>>,
    queue_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    last_external_hit: Mutex<HashMap<String, Instant>>,
    dedup_hits: Mutex<HashMap<String, Instant>>,
}

struct ActiveTriggerGuard {
    inner: Arc<TriggerEngineInner>,
    trigger_id: String,
}

impl Drop for ActiveTriggerGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.active_triggers.lock() {
            guard.remove(&self.trigger_id);
        }
    }
}

impl TriggerEngine {
    pub fn open(
        db: SharedSqlite,
        runtime: Runtime,
        autonomy: AutonomyKernel,
        bus: AttentionBus,
        plugins: PluginRegistry,
        workspace_root: PathBuf,
    ) -> Result<Self, String> {
        let store = TriggerStore::open(db)?;
        Ok(Self {
            inner: Arc::new(TriggerEngineInner {
                store,
                runtime,
                autonomy,
                bus,
                plugins,
                workspace_root,
                scheduler_started: AtomicBool::new(false),
                active_triggers: Mutex::new(HashSet::new()),
                queue_locks: Mutex::new(HashMap::new()),
                last_external_hit: Mutex::new(HashMap::new()),
                dedup_hits: Mutex::new(HashMap::new()),
            }),
        })
    }

    pub fn store(&self) -> &TriggerStore {
        &self.inner.store
    }

    pub fn runtime(&self) -> &Runtime {
        &self.inner.runtime
    }

    /// Spawn the background scheduler loop driving `schedule` triggers.
    pub fn spawn_scheduler(&self) {
        if self
            .inner
            .scheduler_started
            .swap(true, Ordering::SeqCst)
        {
            return;
        }
        let engine = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(SCHEDULER_TICK_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                if engine.inner.runtime.is_draining() {
                    continue;
                }
                let now = Utc::now();
                if let Err(err) = engine.dispatch_due_at(now).await {
                    tracing::warn!(%err, "trigger scheduler dispatch_due failed");
                }
            }
        });
    }

    /// Claim and asynchronously dispatch all due `schedule` triggers at `now`.
    pub async fn dispatch_due_at(&self, now: chrono::DateTime<Utc>) -> Result<usize, String> {
        let due = self.inner.store.claim_due(now)?;
        let count = due.len();
        for trig in due {
            let engine = self.clone();
            let payload = json!({
                "scheduled_at": now.to_rfc3339(),
            });
            tokio::spawn(async move {
                let _ = engine
                    .execute_trigger_record(trig, "schedule", payload)
                    .await;
            });
        }
        Ok(count)
    }

    /// Unified overview combining user triggers, Agent `schedules`, and system built-in loops.
    pub fn unified_overview(&self, include_inactive_schedules: bool) -> Result<UnifiedTriggersOverview, String> {
        let records = self.inner.store.list()?;
        let views: Vec<TriggerView> = records.iter().map(TriggerRecord::to_view).collect();
        let agent_schedules = self
            .inner
            .runtime
            .schedules()
            .list(None, include_inactive_schedules, 100)
            .unwrap_or_default();
        let system_builtins = list_system_builtin_triggers();
        let system_methods = list_system_methods();
        let (runs_24h, failed_24h) = self.inner.store.count_recent_runs_24h();

        let summary = TriggerSummaryStats {
            total: views.len(),
            enabled: views.iter().filter(|t| t.enabled).count(),
            schedule_count: views
                .iter()
                .filter(|t| t.source_kind == TriggerSourceKind::Schedule)
                .count(),
            external_count: views
                .iter()
                .filter(|t| t.source_kind == TriggerSourceKind::External)
                .count(),
            agent_schedule_count: agent_schedules.len(),
            system_builtin_count: system_builtins.len(),
            runs_24h,
            failed_24h,
            agent_scheduler_active: self.inner.runtime.is_agent_scheduler_running(),
            runtime_env: crate::launcher::resolve_runtime_env(),
        };

        Ok(UnifiedTriggersOverview {
            triggers: views,
            agent_schedules,
            system_builtins,
            system_methods,
            summary,
        })
    }

    /// Manually fire a trigger by ID (either sync or async).
    pub async fn fire_manual(
        &self,
        trigger_id: &str,
        payload: Value,
        sync: bool,
    ) -> Result<TriggerFireOutcome, String> {
        let trig = self
            .inner
            .store
            .get(trigger_id)?
            .ok_or_else(|| format!("trigger '{trigger_id}' not found"))?;
        if sync {
            let run = self
                .execute_trigger_record(trig, "manual", payload)
                .await?;
            Ok(TriggerFireOutcome {
                accepted: true,
                sync: true,
                run_id: run.id.clone(),
                run: Some(run),
            })
        } else {
            let input_summary = summarize_payload(&payload);
            let run = self
                .inner
                .store
                .insert_run_start(&trig.id, &trig.name, "manual", &input_summary)?;
            let run_id = run.id.clone();
            let engine = self.clone();
            tokio::spawn(async move {
                let _ = engine
                    .execute_trigger_with_existing_run(trig, run, payload)
                    .await;
            });
            Ok(TriggerFireOutcome {
                accepted: true,
                sync: false,
                run_id,
                run: None,
            })
        }
    }

    /// Manually execute a whitelisted system method directly (used by built-in trigger cards).
    pub async fn fire_system_method_direct(
        &self,
        builtin_id: &str,
        method: &str,
        params: Value,
    ) -> Result<TriggerRunRecord, String> {
        if !super::methods::is_known_system_method(method) {
            return Err(format!("unknown system method '{method}'"));
        }
        let started = Instant::now();
        let input_summary = summarize_payload(&params);
        let run = self.inner.store.insert_run_start(
            builtin_id,
            method,
            "manual",
            &input_summary,
        )?;
        let res = execute_system_method(
            method,
            &params,
            &self.inner.runtime,
            &self.inner.autonomy,
            &self.inner.bus,
            &self.inner.plugins,
        )
        .await;
        let duration_ms = started.elapsed().as_millis() as i64;
        match res {
            Ok((summary, detail)) => self.inner.store.finish_run(
                &run.id,
                builtin_id,
                "ok",
                &truncate_chars(&summary, MAX_SUMMARY_CHARS),
                &detail,
                "",
                duration_ms,
                false,
            ),
            Err(err) => self.inner.store.finish_run(
                &run.id,
                builtin_id,
                "failed",
                "",
                &json!({ "method": method }),
                &truncate_chars(&err, MAX_SUMMARY_CHARS),
                duration_ms,
                false,
            ),
        }
    }

    /// Public self-authenticated external webhook ingress: `POST /api/triggers/hook/{id_or_slug}`.
    pub async fn handle_external_webhook(
        &self,
        id_or_slug: &str,
        headers: &HeaderMap,
        sync_query: Option<bool>,
        raw_body: &[u8],
    ) -> ExternalWebhookOutcome {
        let trig = match self.inner.store.get_by_id_or_slug(id_or_slug) {
            Ok(Some(t)) => t,
            Ok(None) => {
                return ExternalWebhookOutcome {
                    status: StatusCode::NOT_FOUND.as_u16(),
                    body: json!({ "ok": false, "error": "trigger not found" }),
                };
            }
            Err(err) => {
                return ExternalWebhookOutcome {
                    status: StatusCode::INTERNAL_SERVER_ERROR.as_u16(),
                    body: json!({ "ok": false, "error": err }),
                };
            }
        };

        if trig.source_kind != TriggerSourceKind::External {
            return ExternalWebhookOutcome {
                status: StatusCode::BAD_REQUEST.as_u16(),
                body: json!({ "ok": false, "error": "trigger is not an external trigger" }),
            };
        }
        if !trig.enabled {
            return ExternalWebhookOutcome {
                status: StatusCode::SERVICE_UNAVAILABLE.as_u16(),
                body: json!({ "ok": false, "error": "trigger is disabled" }),
            };
        }

        let ext_cfg: ExternalSourceConfig =
            serde_json::from_value(trig.source_config.clone()).unwrap_or_default();
        if ext_cfg.auth_mode != "none" && !verify_external_secret(&trig.external_secret, headers, raw_body) {
            return ExternalWebhookOutcome {
                status: StatusCode::UNAUTHORIZED.as_u16(),
                body: json!({
                    "ok": false,
                    "error": "invalid webhook token or HMAC signature",
                }),
            };
        }

        let payload: Value = if raw_body.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice::<Value>(raw_body) {
                Ok(v) => v,
                Err(_) => json!({ "raw": String::from_utf8_lossy(raw_body).to_string() }),
            }
        };

        // Optional payload field filter
        if let Some(filter_path) = ext_cfg.filter_path.as_deref() {
            let actual = extract_json_path(&payload, filter_path).map(json_value_to_scalar);
            let matched = match (actual.as_deref(), ext_cfg.filter_equals.as_deref()) {
                (Some(val), Some(expected)) => val == expected,
                (Some(val), None) => !val.is_empty() && val != "false" && val != "null",
                (None, _) => false,
            };
            if !matched {
                return ExternalWebhookOutcome {
                    status: StatusCode::OK.as_u16(),
                    body: json!({
                        "ok": true,
                        "matched": false,
                        "skipped": true,
                        "reason": format!("payload filter `{filter_path}` did not match"),
                    }),
                };
            }
        }

        // Optional idempotency deduplication
        let dedup_token = headers
            .get("x-idempotency-key")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                ext_cfg
                    .dedup_path
                    .as_deref()
                    .and_then(|path| extract_json_path(&payload, path))
                    .map(json_value_to_scalar)
                    .filter(|s| !s.is_empty())
            });
        if let Some(token) = dedup_token {
            let cache_key = format!("{}:{token}", trig.id);
            let now = Instant::now();
            if let Ok(mut map) = self.inner.dedup_hits.lock() {
                map.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(DEDUP_WINDOW_SECS));
                if map.contains_key(&cache_key) {
                    return ExternalWebhookOutcome {
                        status: StatusCode::OK.as_u16(),
                        body: json!({
                            "ok": true,
                            "deduplicated": true,
                            "skipped": true,
                        }),
                    };
                }
                map.insert(cache_key, now);
            }
        }

        // Optional rate limit / cooldown
        if let Some(min_secs) = ext_cfg.min_interval_secs.filter(|s| *s > 0) {
            let now = Instant::now();
            if let Ok(mut hits) = self.inner.last_external_hit.lock() {
                if let Some(prev) = hits.get(&trig.id) {
                    if now.duration_since(*prev) < Duration::from_secs(min_secs) {
                        return ExternalWebhookOutcome {
                            status: StatusCode::TOO_MANY_REQUESTS.as_u16(),
                            body: json!({
                                "ok": false,
                                "error": format!("trigger cooldown active ({min_secs}s)"),
                            }),
                        };
                    }
                }
                hits.insert(trig.id.clone(), now);
            }
        }

        let want_sync = sync_query.unwrap_or(ext_cfg.sync_response);
        if want_sync {
            match self
                .execute_trigger_record(trig, "external", payload)
                .await
            {
                Ok(run) => ExternalWebhookOutcome {
                    status: StatusCode::OK.as_u16(),
                    body: json!({
                        "ok": run.status == "ok" || run.status == "skipped",
                        "run_id": run.id,
                        "status": run.status,
                        "output": run.output_summary,
                        "detail": run.detail,
                        "error": if run.error.is_empty() { Value::Null } else { json!(run.error) },
                        "duration_ms": run.duration_ms,
                    }),
                },
                Err(err) => ExternalWebhookOutcome {
                    status: StatusCode::INTERNAL_SERVER_ERROR.as_u16(),
                    body: json!({ "ok": false, "error": err }),
                },
            }
        } else {
            let input_summary = summarize_payload(&payload);
            let run = match self
                .inner
                .store
                .insert_run_start(&trig.id, &trig.name, "external", &input_summary)
            {
                Ok(r) => r,
                Err(err) => {
                    return ExternalWebhookOutcome {
                        status: StatusCode::INTERNAL_SERVER_ERROR.as_u16(),
                        body: json!({ "ok": false, "error": err }),
                    };
                }
            };
            let run_id = run.id.clone();
            let engine = self.clone();
            tokio::spawn(async move {
                let _ = engine
                    .execute_trigger_with_existing_run(trig, run, payload)
                    .await;
            });
            ExternalWebhookOutcome {
                status: StatusCode::ACCEPTED.as_u16(),
                body: json!({
                    "ok": true,
                    "accepted": true,
                    "run_id": run_id,
                }),
            }
        }
    }

    async fn execute_trigger_record(
        &self,
        trig: TriggerRecord,
        fired_by: &str,
        payload: Value,
    ) -> Result<TriggerRunRecord, String> {
        let input_summary = summarize_payload(&payload);
        let run = self
            .inner
            .store
            .insert_run_start(&trig.id, &trig.name, fired_by, &input_summary)?;
        self.execute_trigger_with_existing_run(trig, run, payload)
            .await
    }

    async fn execute_trigger_with_existing_run(
        &self,
        trig: TriggerRecord,
        run: TriggerRunRecord,
        payload: Value,
    ) -> Result<TriggerRunRecord, String> {
        let started = Instant::now();

        // Concurrency guard
        let _queue_guard = match trig.concurrency_policy {
            TriggerConcurrencyPolicy::Skip => {
                let mut active = self
                    .inner
                    .active_triggers
                    .lock()
                    .map_err(|_| "active_triggers mutex poisoned".to_owned())?;
                if active.contains(&trig.id) {
                    drop(active);
                    return self.inner.store.finish_run(
                        &run.id,
                        &trig.id,
                        "skipped",
                        "上一次触发仍在执行中，按并发策略跳过本次触发",
                        &json!({ "reason": "concurrency_skip" }),
                        "",
                        started.elapsed().as_millis() as i64,
                        false,
                    );
                }
                active.insert(trig.id.clone());
                None
            }
            TriggerConcurrencyPolicy::Queue => {
                let lock = {
                    let mut map = self
                        .inner
                        .queue_locks
                        .lock()
                        .map_err(|_| "queue_locks mutex poisoned".to_owned())?;
                    map.entry(trig.id.clone())
                        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                        .clone()
                };
                Some(lock.lock_owned().await)
            }
            TriggerConcurrencyPolicy::Allow => None,
        };

        let _active_guard = if trig.concurrency_policy == TriggerConcurrencyPolicy::Skip {
            Some(ActiveTriggerGuard {
                inner: self.inner.clone(),
                trigger_id: trig.id.clone(),
            })
        } else {
            None
        };

        let fired_at_utc = Utc::now();
        let timeout = Duration::from_secs(trig.timeout_secs.clamp(1, super::MAX_TIMEOUT_SECS));

        let exec_res = match trig.action_kind {
            TriggerActionKind::AgentMessage => {
                self.exec_agent_message(&trig, &run, &payload, fired_at_utc, timeout)
                    .await
            }
            TriggerActionKind::SystemMethod => {
                self.exec_system_method(&trig, &run, &payload, fired_at_utc, timeout)
                    .await
            }
            TriggerActionKind::Script => {
                self.exec_script(&trig, &run, &payload, fired_at_utc, timeout)
                    .await
            }
        };

        let duration_ms = started.elapsed().as_millis() as i64;
        let finished = match exec_res {
            Ok((summary, detail)) => self.inner.store.finish_run(
                &run.id,
                &trig.id,
                "ok",
                &truncate_chars(&summary, MAX_SUMMARY_CHARS),
                &detail,
                "",
                duration_ms,
                true,
            )?,
            Err(err) => {
                let err_clean = truncate_chars(&err, MAX_SUMMARY_CHARS);
                if trig.notify_on_failure {
                    let _ = self.inner.bus.publish_notice(NewNotice {
                        level: ServiceNoticeLevel::Warning,
                        attention_level: AttentionLevel::L2,
                        category: "trigger".into(),
                        title: format!("触发器执行失败：{}", trig.name),
                        detail: err_clean.clone(),
                        agent_id: String::new(),
                        agent_name: "触发器中心".into(),
                        session_id: String::new(),
                        deduplicate: true,
                    });
                }
                self.inner.store.finish_run(
                    &run.id,
                    &trig.id,
                    "failed",
                    "",
                    &json!({ "action_kind": trig.action_kind.as_str() }),
                    &err_clean,
                    duration_ms,
                    true,
                )?
            }
        };

        Ok(finished)
    }

    async fn exec_agent_message(
        &self,
        trig: &TriggerRecord,
        run: &TriggerRunRecord,
        payload: &Value,
        fired_at: chrono::DateTime<Utc>,
        timeout: Duration,
    ) -> Result<(String, Value), String> {
        let cfg: AgentMessageActionConfig = serde_json::from_value(trig.action_config.clone())
            .map_err(|e| format!("invalid agent_message config: {e}"))?;
        let _agent = self
            .inner
            .runtime
            .agents()
            .get(&cfg.agent_id)
            .map_err(|e| format!("target agent '{}' not found: {e}", cfg.agent_id))?;

        let rendered = render_template(&cfg.message_template, trig, &run.fired_by, fired_at, payload);
        let full_message = format!(
            "[Trigger · {} · {}]\n{}",
            trig.name,
            format_local_time(fired_at),
            rendered
        );

        match cfg.session_target.as_str() {
            "job_queue" => {
                let out = self.inner.autonomy.jobs().enqueue(EnqueueJobInput {
                    agent_id: cfg.agent_id.clone(),
                    lane: Some("immediate".into()),
                    kind: None,
                    parent_job_id: None,
                    title: format!("触发器：{}", trig.name),
                    prompt: full_message,
                    priority: Some(60),
                    concurrency_key: None,
                    dedup_key: None,
                    work_dir: None,
                    run_at: None,
                    delay_secs: None,
                    cron_expr: None,
                    verify_spec: None,
                    source: Some(format!("trigger:{}", trig.id)),
                    external_ref: Some(run.id.clone()),
                    callback_url: None,
                    callback_secret: None,
                    model_override: cfg.model_override.clone(),
                    max_retries: None,
                })?;
                Ok((
                    format!("已投递到 {} 的后台队列（job={}）", cfg.agent_id, out.job.id),
                    json!({
                        "agent_id": cfg.agent_id,
                        "session_target": "job_queue",
                        "job_id": out.job.id,
                    }),
                ))
            }
            "background" => {
                let sid = format!("bg-trg-{}", &Uuid::new_v4().simple().to_string()[..8]);
                let bg_session = HotSession {
                    id: sid.clone(),
                    agent_id: cfg.agent_id.clone(),
                    kind: SessionKind::Background,
                    engine: SessionEngine::Api,
                    model: cfg.model_override.clone(),
                    target_device: None,
                    acp_device: None,
                    acp_host_device: None,
                    acp_session_id: None,
                    acp_pending_sync_seqs: Vec::new(),
                    acp_synced_guide_hash: None,
                    acp_mode: None,
                    acp_model: None,
                    acp_usage: None,
                    parent_session_id: Some(MAIN_SESSION_ID.to_owned()),
                    goal: Some(format!("Trigger: {}", trig.name)),
                    cwd: None,
                    capability: cfg.capability.clone(),
                    background: true,
                    keep_open: false,
                    status: SessionStatus::Active,
                    summary: None,
                    watermark_seq: 0,
                    activated_tool_groups: Vec::new(),
                    entries: Vec::new(),
                    created_at: fired_at,
                    updated_at: fired_at,
                };
                self.inner
                    .runtime
                    .sessions()
                    .create(&bg_session)
                    .await
                    .map_err(|e| format!("create background session failed: {e}"))?;

                let req = TurnRequest {
                    agent_id: cfg.agent_id.clone(),
                    session_id: sid.clone(),
                    message: full_message,
                    images: Vec::new(),
                    model_override: cfg.model_override.clone(),
                };
                let outcome = tokio::time::timeout(
                    timeout,
                    self.inner.runtime.run_turn(req, None),
                )
                .await;

                let _ = self
                    .inner
                    .runtime
                    .sessions()
                    .close_and_remove(&cfg.agent_id, &sid)
                    .await;

                let turn = outcome
                    .map_err(|_| format!("agent background turn timed out after {}s", timeout.as_secs()))?
                    .map_err(|e| format!("agent turn error: {e}"))?;

                let reply_preview = if turn.content.trim().is_empty() {
                    format!("{} 已在后台会话完成处理", cfg.agent_id)
                } else {
                    turn.content.clone()
                };
                Ok((
                    reply_preview,
                    json!({
                        "agent_id": cfg.agent_id,
                        "session_id": sid,
                        "session_target": "background",
                        "reply": truncate_chars(&turn.content, 4000),
                    }),
                ))
            }
            _ => {
                // Default: deliver to agent's main session
                let req = TurnRequest {
                    agent_id: cfg.agent_id.clone(),
                    session_id: MAIN_SESSION_ID.to_owned(),
                    message: full_message,
                    images: Vec::new(),
                    model_override: cfg.model_override.clone(),
                };
                let turn = tokio::time::timeout(
                    timeout,
                    self.inner.runtime.run_turn(req, None),
                )
                .await
                .map_err(|_| format!("agent main turn timed out after {}s", timeout.as_secs()))?
                .map_err(|e| format!("agent turn error: {e}"))?;

                let reply_preview = if turn.content.trim().is_empty() {
                    format!("已发送至 {} 主会话并完成", cfg.agent_id)
                } else {
                    turn.content.clone()
                };
                Ok((
                    reply_preview,
                    json!({
                        "agent_id": cfg.agent_id,
                        "session_id": MAIN_SESSION_ID,
                        "session_target": "main",
                        "reply": truncate_chars(&turn.content, 4000),
                    }),
                ))
            }
        }
    }

    async fn exec_system_method(
        &self,
        trig: &TriggerRecord,
        run: &TriggerRunRecord,
        payload: &Value,
        fired_at: chrono::DateTime<Utc>,
        timeout: Duration,
    ) -> Result<(String, Value), String> {
        let cfg: SystemMethodActionConfig = serde_json::from_value(trig.action_config.clone())
            .map_err(|e| format!("invalid system_method config: {e}"))?;
        let rendered_params =
            render_value_templates(&cfg.params, trig, &run.fired_by, fired_at, payload);
        tokio::time::timeout(
            timeout,
            execute_system_method(
                &cfg.method,
                &rendered_params,
                &self.inner.runtime,
                &self.inner.autonomy,
                &self.inner.bus,
                &self.inner.plugins,
            ),
        )
        .await
        .map_err(|_| format!("system method '{}' timed out after {}s", cfg.method, timeout.as_secs()))?
    }

    async fn exec_script(
        &self,
        trig: &TriggerRecord,
        run: &TriggerRunRecord,
        payload: &Value,
        fired_at: chrono::DateTime<Utc>,
        timeout: Duration,
    ) -> Result<(String, Value), String> {
        let policy = self.inner.runtime.security_policy();
        if policy.mode == PermissionMode::ReadOnly {
            return Err("当前安全策略处于只读模式（read_only），禁止执行脚本触发器".into());
        }

        let cfg: ScriptActionConfig = serde_json::from_value(trig.action_config.clone())
            .map_err(|e| format!("invalid script config: {e}"))?;

        let cwd = match cfg.working_dir.as_deref() {
            Some(dir) if !dir.trim().is_empty() => {
                let p = PathBuf::from(dir.trim());
                if p.is_absolute() {
                    p
                } else {
                    self.inner.workspace_root.join(p)
                }
            }
            _ => self.inner.workspace_root.clone(),
        };
        if !cwd.is_dir() {
            return Err(format!("working_dir '{}' does not exist", cwd.display()));
        }

        // Resolve optional Vault credentials into env vars + collect redaction pairs
        let mut cred_env: Vec<(String, String)> = Vec::new();
        let mut redactions: Vec<(String, String)> = Vec::new();
        for cred_id in &cfg.credential_ids {
            let resolved = self
                .inner
                .runtime
                .credentials()
                .resolve_unscoped(cred_id)
                .map_err(|e| format!("resolve credential '{cred_id}': {e}"))?;
            if !resolved.view.enabled {
                return Err(format!("credential '{cred_id}' is disabled"));
            }
            for (field, env_name) in &resolved.view.env_mapping {
                if let Some(val) = resolved.field(field) {
                    cred_env.push((env_name.clone(), val.to_owned()));
                }
            }
            if resolved.view.env_mapping.is_empty() {
                if let Some(primary) = resolved.primary_secret() {
                    let env_name = format!(
                        "CRED_{}",
                        cred_id
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
                            .collect::<String>()
                    );
                    cred_env.push((env_name, primary.to_owned()));
                }
            }
            redactions.extend(resolved.redaction_pairs());
        }

        let mut cmd = build_script_command(&cfg, &cwd)?;
        cmd.current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        // Trigger context env vars
        cmd.env("ASTMORA_TRIGGER_ID", &trig.id)
            .env("ASTMORA_TRIGGER_NAME", &trig.name)
            .env("ASTMORA_TRIGGER_RUN_ID", &run.id)
            .env("ASTMORA_TRIGGER_FIRED_BY", &run.fired_by)
            .env("ASTMORA_TRIGGER_FIRED_AT", fired_at.to_rfc3339());

        for (k, v) in &cfg.env {
            let rendered_v = render_template(v, trig, &run.fired_by, fired_at, payload);
            cmd.env(k, rendered_v);
        }
        for (k, v) in &cred_env {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed spawning script process: {e}"))?;

        if let Some(mut stdin) = child.stdin.take() {
            let stdin_payload = json!({
                "trigger_id": trig.id,
                "trigger_name": trig.name,
                "run_id": run.id,
                "fired_by": run.fired_by,
                "fired_at": fired_at.to_rfc3339(),
                "payload": payload,
            });
            let bytes = serde_json::to_vec(&stdin_payload).unwrap_or_default();
            let _ = stdin.write_all(&bytes).await;
            let _ = stdin.shutdown().await;
        }

        let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(err)) => return Err(format!("script wait error: {err}")),
            Err(_) => {
                return Err(format!(
                    "script timed out after {}s",
                    timeout.as_secs()
                ));
            }
        };

        let exit_code = output.status.code().unwrap_or(-1);
        let raw_stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let raw_stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let stdout = truncate_chars(
            &redact_secrets_in_text(&raw_stdout, &redactions),
            MAX_SCRIPT_OUTPUT_CHARS,
        );
        let stderr = truncate_chars(
            &redact_secrets_in_text(&raw_stderr, &redactions),
            MAX_SCRIPT_OUTPUT_CHARS,
        );

        let detail = json!({
            "exit_code": exit_code,
            "stdout": stdout,
            "stderr": stderr,
            "working_dir": cwd.display().to_string(),
        });

        if output.status.success() {
            let preview = stdout
                .trim()
                .lines()
                .last()
                .filter(|l| !l.trim().is_empty())
                .map(|l| format!("exit 0 · {l}"))
                .unwrap_or_else(|| "exit 0（脚本执行成功）".to_owned());
            Ok((preview, detail))
        } else {
            let err_hint = if !stderr.trim().is_empty() {
                stderr.trim().to_owned()
            } else if !stdout.trim().is_empty() {
                stdout.trim().to_owned()
            } else {
                format!("script exited with code {exit_code}")
            };
            Err(format!("exit {exit_code}: {}", truncate_chars(&err_hint, 360)))
        }
    }
}

fn build_script_command(cfg: &ScriptActionConfig, cwd: &Path) -> Result<Command, String> {
    let interp = cfg.interpreter.trim();
    if cfg.mode == "file" {
        let raw_path = cfg.script.trim();
        let path = PathBuf::from(raw_path);
        let resolved = if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        };
        if !resolved.is_file() {
            return Err(format!("script file '{}' not found", resolved.display()));
        }
        let mut cmd = match interp {
            "" | "direct" => Command::new(&resolved),
            other => {
                let mut c = Command::new(other);
                c.arg(&resolved);
                c
            }
        };
        cmd.args(&cfg.args);
        Ok(cmd)
    } else {
        let mut cmd = match interp {
            "python" | "python3" => {
                let mut c = Command::new(interp);
                c.arg("-c").arg(&cfg.script);
                c
            }
            "node" => {
                let mut c = Command::new("node");
                c.arg("-e").arg(&cfg.script);
                c
            }
            "sh" => {
                let mut c = Command::new("sh");
                c.arg("-c").arg(&cfg.script);
                c
            }
            "" | "bash" => {
                let (mut c, shell) =
                    astmora_core::runtime::tools::build_tokio_shell_command(&cfg.script)
                        .map_err(|e| format!("resolve trigger shell: {e}"))?;
                if !cfg.args.is_empty() {
                    if shell.kind == astmora_core::runtime::tools::HostShellKind::PowerShell {
                        c.env(
                            "ASTMORA_TRIGGER_ARGS",
                            serde_json::to_string(&cfg.args).unwrap_or_default(),
                        );
                    } else {
                        c.arg("trigger-script");
                        c.args(&cfg.args);
                    }
                }
                return Ok(c);
            }
            other => {
                let mut c = Command::new(other);
                c.arg("-c").arg(&cfg.script);
                c
            }
        };
        if !cfg.args.is_empty() {
            if matches!(interp, "" | "bash" | "sh") {
                cmd.arg("trigger-script");
            }
            cmd.args(&cfg.args);
        }
        Ok(cmd)
    }
}

fn verify_external_secret(secret: &str, headers: &HeaderMap, raw_body: &[u8]) -> bool {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return true;
    }

    // 1. X-Astmora-Signature-256 or X-Signature-256 (HMAC-SHA256)
    for hdr_name in ["x-astmora-signature-256", "x-signature-256"] {
        if let Some(sig_hdr) = headers
            .get(hdr_name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
        {
            let provided = sig_hdr.strip_prefix("sha256=").unwrap_or(sig_hdr);
            let expected = hmac_sha256_hex(trimmed.as_bytes(), raw_body);
            if constant_time_eq(expected.as_bytes(), provided.to_ascii_lowercase().as_bytes()) {
                return true;
            }
        }
    }

    // 2. X-Trigger-Token
    if let Some(tok) = headers
        .get("x-trigger-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    {
        if constant_time_eq(trimmed.as_bytes(), tok.as_bytes()) {
            return true;
        }
    }

    // 3. Authorization: Bearer <secret>
    if let Some(auth_hdr) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    {
        if let Some(token) = auth_hdr
            .strip_prefix("Bearer ")
            .or_else(|| auth_hdr.strip_prefix("bearer "))
        {
            if constant_time_eq(trimmed.as_bytes(), token.trim().as_bytes()) {
                return true;
            }
        }
    }

    false
}

pub fn extract_json_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.trim().split('.') {
        let seg = segment.trim();
        if seg.is_empty() {
            continue;
        }
        match current {
            Value::Object(map) => {
                current = map.get(seg)?;
            }
            Value::Array(arr) => {
                let idx = seg.parse::<usize>().ok()?;
                current = arr.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(current)
}

fn json_value_to_scalar(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

pub fn render_template(
    template: &str,
    trig: &TriggerRecord,
    fired_by: &str,
    fired_at: chrono::DateTime<Utc>,
    payload: &Value,
) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        if let Some(close) = after_open.find("}}") {
            let key = after_open[..close].trim();
            let replacement = match key {
                "trigger.id" => trig.id.clone(),
                "trigger.name" => trig.name.clone(),
                "fired_by" => fired_by.to_owned(),
                "fired_at" => format_local_time(fired_at),
                "fired_at_utc" => fired_at.to_rfc3339(),
                "payload" => serde_json::to_string_pretty(payload).unwrap_or_else(|_| "{}".into()),
                _ if key.starts_with("payload.") => {
                    let sub = &key["payload.".len()..];
                    extract_json_path(payload, sub)
                        .map(json_value_to_scalar)
                        .unwrap_or_default()
                }
                _ => format!("{{{{{key}}}}}"),
            };
            out.push_str(&replacement);
            rest = &after_open[close + 2..];
        } else {
            out.push_str(&rest[open..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

fn render_value_templates(
    val: &Value,
    trig: &TriggerRecord,
    fired_by: &str,
    fired_at: chrono::DateTime<Utc>,
    payload: &Value,
) -> Value {
    match val {
        Value::String(s) => Value::String(render_template(s, trig, fired_by, fired_at, payload)),
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|item| render_value_templates(item, trig, fired_by, fired_at, payload))
                .collect(),
        ),
        Value::Object(map) => {
            let mut next = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                next.insert(
                    k.clone(),
                    render_value_templates(v, trig, fired_by, fired_at, payload),
                );
            }
            Value::Object(next)
        }
        other => other.clone(),
    }
}

fn summarize_payload(payload: &Value) -> String {
    if payload.is_null() || payload.as_object().is_some_and(|m| m.is_empty()) {
        return String::new();
    }
    truncate_chars(&payload.to_string(), 240)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}
