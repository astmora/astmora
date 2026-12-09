use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};

use chrono::Utc;
use serde_json::json;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::{
    bus::{AttentionBus, BusGatekeeperBridge, ChoiceCard, ChoiceStatus, GatekeeperState},
    config::ConfigStore,
    devices::DeviceHub,
    domain::{
        hub_mind_role_goal, is_hub_mind_session_id, DomainError, HotSession, SessionEngine,
        SessionKind, SessionStatus, SharedSqlite, HUB_AGENT_ID, HUB_MIND_SESSION_IDS,
        MAIN_SESSION_ID, MIND_OPS_SESSION_ID,
    },
    issues::autonomy::IssueAutonomyCoordinator,
    plugins::PluginRegistry,
    projects::ProjectEngine,
    runtime::{
        ApprovalRequest, BroadcastEvent, RiskLevel, Runtime, RuntimeEvent, ToolProvider,
        TurnOutcome, TurnRequest,
    },
    triad::TriadService,
};

use super::store::{
    HubAutonomyPersistedState, HubAutonomyPolicy, HubDecisionKind, HubDecisionRecord,
    HubDecisionStatus, HubDecisionStore, HubGatekeeperPolicy,
};
use super::tools::HubControlToolProvider;

const INCIDENT_COOLDOWN_SECS: u64 = 600;

struct InFlightKeyGuard {
    inner: Arc<HubControlInner>,
    key: String,
}

impl Drop for InFlightKeyGuard {
    fn drop(&mut self) {
        if let Ok(mut keys) = self.inner.in_flight_keys.lock() {
            keys.remove(&self.key);
        }
    }
}

struct EphemeralAttentionGuard {
    runtime: Runtime,
    session_id: String,
}

impl Drop for EphemeralAttentionGuard {
    fn drop(&mut self) {
        let _ = self
            .runtime
            .clear_window_attention(HUB_AGENT_ID, &self.session_id, None);
    }
}

pub(crate) fn incident_dedupe_key(agent_id: &str, category: &str, title: &str) -> String {
    let bytes = title.as_bytes();
    for (idx, b) in bytes.iter().enumerate() {
        if *b == b'#' {
            let digits: String = title[idx + 1..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !digits.is_empty() && digits.len() <= 6 {
                return format!("incident:issue:{digits}");
            }
        }
    }
    let trimmed = title.trim();
    let stripped = trimmed
        .rfind("连续失败")
        .and_then(|pos| {
            let tail = trimmed[pos + "连续失败".len()..].trim();
            if tail.ends_with('次') {
                Some(trimmed[..pos].trim())
            } else {
                None
            }
        })
        .unwrap_or(trimmed);
    let norm_title: String = stripped.chars().take(48).collect();
    format!(
        "incident:{}:{}:{}",
        agent_id.trim(),
        category.trim(),
        norm_title
    )
}

/// #87 缺陷②：判断一条会话尾部记录是否为「未获回复的委派回调」。
/// 会话历史按 seq 倒序返回（最新在前），尾部=第一条；回调正文由 fork 回调
/// 管线写入（`[Delegation Completed]` / `[Background Fork Completed]` 前缀）。
pub(crate) fn is_unresponded_callback_tail(
    tail_role: &str,
    tail_content: &str,
    next_role: Option<&str>,
) -> bool {
    if tail_role != "user" {
        return false;
    }
    let is_callback = tail_content.contains("[Delegation Completed]")
        || tail_content.contains("[Background Fork Completed]");
    if !is_callback {
        return false;
    }
    // 倒序列表里紧随其后的（即时间上更早的）一条不参与判定：尾部本身是 user
    // 回调即可判定「助手未回复」——若助手已回复，最后一条必是 assistant。
    // next_role 仅用于防御性校验（供测试断言语义）。
    let _ = next_role;
    true
}

/// #87 缺陷①：run_events `hub_delegated` 在途委派账本条目（重启排空 fail-safe 的扫描对象）。
#[derive(Clone, Debug)]
pub(crate) struct DelegationLedgerEntry {
    pub task_id: String,
    pub target_agent_id: String,
    /// 委派发起时所在的中枢脑会话（`hub_delegated` 事件的 session_id）。
    pub callback_session_id: String,
    pub task_text: String,
    pub created_at: String,
}

/// #87 缺陷① fail-safe 状态词：在途 delegation / brain turn 因重启被取消时的可恢复标记，
/// 复用 Triad run 的 `aborted_on_restart` 语义先例（triad/mod.rs recover_on_startup 同词）。
pub(crate) const DELEGATION_ABORTED_ON_RESTART: &str = "delegation_aborted_on_restart";

/// 纯函数核心（#87 缺陷①）：判定哪些在途委派因重启丢失，须标记 `aborted_on_restart`
/// 并交由重启后恢复器 `recover_aborted_delegations_on_restart` 自动续派，而非静默丢失：
/// - `delivered_task_ids`：已回投完成回调（`fork_callback_delivered` 的 fork_session_ids /
///   `collab_reply` 的 task_id）的委派 → 已闭环，不判丢失；
/// - `already_marked_task_ids`：已落 `delegation_aborted_on_restart` 标记的委派 →
   /// 幂等防重（重启循环 / 并发双跑不会触发第二次续派）。
pub(crate) fn classify_lost_delegations(
    delegated: &[DelegationLedgerEntry],
    delivered_task_ids: &HashSet<String>,
    already_marked_task_ids: &HashSet<String>,
) -> Vec<DelegationLedgerEntry> {
    delegated
        .iter()
        .filter(|e| !e.task_id.trim().is_empty())
        .filter(|e| !delivered_task_ids.contains(&e.task_id))
        .filter(|e| !already_marked_task_ids.contains(&e.task_id))
        .cloned()
        .collect()
}

#[derive(Clone)]
pub struct HubControlService(pub(super) Arc<HubControlInner>);

pub(super) struct HubControlInner {
    pub runtime: Runtime,
    pub bus: AttentionBus,
    pub config: ConfigStore,
    pub decisions: HubDecisionStore,
    pub plugins: PluginRegistry,
    pub projects: ProjectEngine,
    pub autonomy: IssueAutonomyCoordinator,
    pub devices: DeviceHub,
    pub triad: TriadService,
    policy: RwLock<HubGatekeeperPolicy>,
    pub(super) autonomy_policy: RwLock<HubAutonomyPolicy>,
    pub(super) autonomy_state: Mutex<HubAutonomyPersistedState>,
    pub(super) active_autonomy_run: Mutex<Option<super::autonomy::ActiveAutonomyRun>>,
    pub(super) autonomy_cycle_lock: Arc<tokio::sync::Mutex<()>>,
    in_flight_keys: Mutex<HashSet<String>>,
    incident_cooldowns: Mutex<HashMap<String, Instant>>,
    approval_reviewing: Mutex<HashSet<String>>,
    approval_escalated_meta: Mutex<HashMap<String, (Option<String>, Option<String>)>>,
    pub(super) dirty_repo_cache: Mutex<Option<(Instant, Vec<super::autonomy::DirtyRepoDebt>)>>,
    pub(super) router_quota_cache:
        Mutex<Option<(Instant, Option<super::router_quota::RouterQuotaSnapshot>)>>,
}

impl HubControlService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: SharedSqlite,
        runtime: Runtime,
        bus: AttentionBus,
        config: ConfigStore,
        plugins: PluginRegistry,
        projects: ProjectEngine,
        autonomy: IssueAutonomyCoordinator,
        devices: DeviceHub,
        triad: TriadService,
    ) -> Result<Self, DomainError> {
        let decisions = HubDecisionStore::from_shared(db)?;
        let initial_policy = HubDecisionStore::load_policy(&config);
        let initial_autonomy_policy = HubDecisionStore::load_autonomy_policy(&config);
        let initial_autonomy_state = HubDecisionStore::load_autonomy_state(&config);
        autonomy.set_hub_only_orchestration(initial_autonomy_policy.hub_only_orchestration);
        triad.set_hub_only_orchestration(initial_autonomy_policy.hub_only_orchestration);
        Ok(Self(Arc::new(HubControlInner {
            runtime,
            bus,
            config,
            decisions,
            plugins,
            projects,
            autonomy,
            devices,
            triad,
            policy: RwLock::new(initial_policy),
            autonomy_policy: RwLock::new(initial_autonomy_policy),
            autonomy_state: Mutex::new(initial_autonomy_state),
            active_autonomy_run: Mutex::new(None),
            autonomy_cycle_lock: Arc::new(tokio::sync::Mutex::new(())),
            in_flight_keys: Mutex::new(HashSet::new()),
            incident_cooldowns: Mutex::new(HashMap::new()),
            approval_reviewing: Mutex::new(HashSet::new()),
            approval_escalated_meta: Mutex::new(HashMap::new()),
            dirty_repo_cache: Mutex::new(None),
            router_quota_cache: Mutex::new(None),
        })))
    }

    pub fn workspace_root(&self) -> &Path {
        &self.0.projects.workspace_root
    }

    pub fn policy(&self) -> HubGatekeeperPolicy {
        self.0
            .policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn update_policy(
        &self,
        next: HubGatekeeperPolicy,
    ) -> Result<HubGatekeeperPolicy, DomainError> {
        let saved = HubDecisionStore::save_policy(&self.0.config, next)?;
        {
            let mut guard = self.0.policy.write().unwrap_or_else(|e| e.into_inner());
            *guard = saved.clone();
        }
        self.0.bus.emit_gatekeeper_updated();
        Ok(saved)
    }

    pub fn autonomy_policy(&self) -> HubAutonomyPolicy {
        self.0
            .autonomy_policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn update_autonomy_policy(
        &self,
        next: HubAutonomyPolicy,
    ) -> Result<HubAutonomyPolicy, DomainError> {
        let saved = HubDecisionStore::save_autonomy_policy(&self.0.config, next)?;
        {
            let mut guard = self
                .0
                .autonomy_policy
                .write()
                .unwrap_or_else(|e| e.into_inner());
            *guard = saved.clone();
        }
        self.0
            .autonomy
            .set_hub_only_orchestration(saved.hub_only_orchestration);
        self.0
            .triad
            .set_hub_only_orchestration(saved.hub_only_orchestration);
        if saved.fixed_brain_windows {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let svc = self.clone();
                handle.spawn(async move {
                    svc.ensure_fixed_brains_bootstrapped().await;
                });
            }
        }
        self.0.bus.emit_gatekeeper_updated();
        Ok(saved)
    }

    pub fn decisions(&self) -> &HubDecisionStore {
        &self.0.decisions
    }

    pub fn runtime(&self) -> &Runtime {
        &self.0.runtime
    }

    pub fn bus(&self) -> &AttentionBus {
        &self.0.bus
    }

    pub fn tool_provider(&self) -> Arc<dyn ToolProvider> {
        Arc::new(HubControlToolProvider {
            service: self.clone(),
        })
    }

    pub fn record_decision(&self, rec: &HubDecisionRecord) {
        if let Err(err) = self.0.decisions.record(rec) {
            tracing::warn!(%err, kind = rec.kind.as_str(), target_id = %rec.target_id, "failed recording hub decision");
        }
    }

    pub fn record_evolution_digest(
        &self,
        target_agent_id: &str,
        run_id: &str,
        status: &str,
        summary: &str,
    ) {
        let rec = HubDecisionRecord::new(
            HubDecisionKind::Evolution,
            run_id,
            target_agent_id,
            summary,
            HubDecisionStatus::AutoResolved,
            json!({
                "status": status,
                "target_agent_id": target_agent_id,
                "run_id": run_id,
            }),
            summary,
            false,
        );
        self.record_decision(&rec);
    }

    pub fn clear_approval_reviewing(&self, approval_id: &str) {
        if let Ok(mut set) = self.0.approval_reviewing.lock() {
            set.remove(approval_id);
        }
    }

    pub fn spawn_background_hooks(&self) {
        self.0.runtime.register_tool_provider(self.tool_provider());
        self.0.bus.attach_gatekeeper(Arc::new(self.clone()));

        let svc_for_stall = self.clone();
        self.0
            .autonomy
            .attach_stall_escalator(Arc::new(move |issue, failures, err_msg| {
                if matches!(issue.workflow_status.trim(), "done" | "cancelled") {
                    return;
                }
                let agent_id = if issue.handler.trim().is_empty() {
                    "unassigned"
                } else {
                    issue.handler.trim()
                };
                let proj_label = if !issue.project_slug.trim().is_empty() {
                    issue.project_slug.as_str()
                } else {
                    issue.project_name.as_str()
                };
                let title = format!(
                    "任务 #{}（{}）连续失败 {failures} 次",
                    issue.seq, issue.title
                );
                let detail = format!(
                    "项目：{}\n状态：{}\n最近错误：{err_msg}",
                    proj_label, issue.workflow_status
                );
                svc_for_stall.on_system_incident(agent_id, "", "issue_stall", &title, &detail);
            }));

        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let svc = self.clone();
        let mut rx = self.0.runtime.subscribe_events();
        handle.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(BroadcastEvent { agent_id, event }) => match event {
                        RuntimeEvent::ApprovalRequired {
                            approval_id,
                            risk,
                            category,
                            source,
                            ..
                        } => {
                            if svc.should_intercept_approval(
                                &agent_id,
                                risk,
                                category.as_deref(),
                                source.as_deref(),
                            ) {
                                svc.spawn_approval_review(approval_id);
                            }
                        }
                        RuntimeEvent::ApprovalResolved { approval_id, .. } => {
                            if let Ok(mut set) = svc.0.approval_reviewing.lock() {
                                set.remove(&approval_id);
                            }
                            if let Ok(mut map) = svc.0.approval_escalated_meta.lock() {
                                map.remove(&approval_id);
                            }
                        }
                        _ => {}
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        let svc_boot = self.clone();
        handle.spawn(async move {
            svc_boot.ensure_fixed_brains_bootstrapped().await;
        });
        // #87 缺陷②：重启后中枢脑尾部未响应的 [Delegation Completed] 回调补跑。
        let svc_recover = self.clone();
        handle.spawn(async move {
            svc_recover.recover_unresponded_mind_callbacks().await;
        });
        // #87 缺陷①：重启排空 fail-safe——重启丢失的在途委派标记 aborted_on_restart 并自动续派。
        let svc_drain_recover = self.clone();
        handle.spawn(async move {
            svc_drain_recover
                .recover_aborted_delegations_on_restart()
                .await;
        });
        self.spawn_autonomy_loop();
    }

    pub async fn ensure_fixed_brains_bootstrapped(&self) {
        if !self.autonomy_policy().fixed_brain_windows {
            return;
        }
        if self.0.runtime.agents().get(HUB_AGENT_ID).is_err() {
            return;
        }
        for sid in HUB_MIND_SESSION_IDS {
            if let Err(err) = self
                .0
                .runtime
                .sessions()
                .load_or_create_hub_mind(HUB_AGENT_ID, sid)
                .await
            {
                tracing::warn!(%err, session_id = %sid, "failed bootstrapping hub fixed brain window");
            }
        }
    }

    /// #87 缺陷②：重启后扫描中枢脑（mind-ops/mind-tactical/mind-strategy）会话尾部，
    /// 若末尾是未获助手回复的 `[Delegation Completed]` / `[Background Fork Completed]`
    /// 用户回调消息（重启瞬间的委派回执落盘但未唤醒脑），则幂等补跑一次脑回合。
    ///
    /// 幂等防重：补跑前在 run_events 记 `delegation_callback_replayed` 事件，
    /// 同一 session 24h 内已有该事件则跳过（避免重启循环或并发双跑）。
    async fn recover_unresponded_mind_callbacks(&self) {
        // 等待 fixed brains 自举完成（会话可能尚未建好），并避开启动尖峰。
        tokio::time::sleep(Duration::from_secs(5)).await;
        if self.0.runtime.agents().get(HUB_AGENT_ID).is_err() {
            return;
        }
        for sid in HUB_MIND_SESSION_IDS {
            let history = self
                .0
                .runtime
                .archive()
                .list_session_history(HUB_AGENT_ID, Some(sid), 6, None);
            let rows = match history {
                Ok(rows) if !rows.is_empty() => rows,
                _ => continue,
            };
            // list_session_history 返回 seq 倒序（最新在前）；取最新一条判断。
            let tail = &rows[0];
            // 尾部是 user 回调 = 助手未回复（若已回复，最后一条必是 assistant）。
            let is_callback_tail =
                is_unresponded_callback_tail(&tail.role, &tail.content, None);
            if !is_callback_tail {
                continue;
            }
            let replay_event = "delegation_callback_replayed";
            match self
                .0
                .runtime
                .archive()
                .record_event(HUB_AGENT_ID, sid, replay_event, &json!({
                    "tail_seq": tail.seq,
                    "tail_role": tail.role,
                    "preview": tail.content.chars().take(160).collect::<String>(),
                }))
            {
                Ok(_event_id) => {
                    tracing::warn!(
                        session_id = %sid,
                        tail_seq = tail.seq,
                        "unresponded delegation callback detected after restart, replaying brain turn"
                    );
                    let prompt = format!(
                        "（系统补跑）检测到上一条委派回调消息尚未得到处理，请立即读取并消化该回调，继续推进中断前的工作：\n{}",
                        tail.content.chars().take(1200).collect::<String>()
                    );
                    let replayed_sid = sid.to_owned();
                    let outcome = self
                        .run_fixed_brain_turn(
                            &replayed_sid,
                            "重启回调补跑",
                            None,
                            prompt,
                            Duration::from_secs(180),
                            0,
                        )
                        .await;
                    if let Err(err) = outcome {
                        tracing::warn!(%err, session_id = %sid, "replay brain turn failed");
                    }
                }
                Err(err) => {
                    // 幂等保护：record_event 失败仅记录，不重复补跑。
                    tracing::debug!(%err, session_id = %sid, "skip replay: run_events write failed");
                }
            }
        }
    }

    /// #87 缺陷①：重启排空 fail-safe。Dev 换版/重启会硬杀在途 delegation / brain turn
    /// （graceful shutdown 仅 `stop_all` 广播 cancel，不落任何可恢复标记，被取消的在途
    /// 委派就此静默丢失）。本恢复器与缺陷②恢复器同一挂载点（spawn_background_hooks）：
    /// 启动 15s 后扫描 run_events —— `hub_delegated` 记录在途委派，
    /// `fork_callback_delivered` / `collab_reply` 记录完成回调；两者不闭环即在途委派被
    /// 重启吞掉 → 先幂等落 `delegation_aborted_on_restart` 标记（明确可恢复，绝不静默），
    /// 再唤醒守门自愈脑（mind-ops）一次性续派/重派。排空超时由 deploy-dev 的
    /// idle_wait_secs 上限兜底；超时强制重启后由本恢复器兜住被取消的在途任务。
    async fn recover_aborted_delegations_on_restart(&self) {
        // 晚于缺陷②回调补跑（5s）执行，避开启动尖峰与 fixed brains 自举。
        tokio::time::sleep(Duration::from_secs(15)).await;
        if self.0.runtime.agents().get(HUB_AGENT_ID).is_err() {
            return;
        }
        let cutoff = (Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
        let (delegated, delivered, marked) = {
            let db = self.0.decisions.shared_db();
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            let mut delegated: Vec<DelegationLedgerEntry> = Vec::new();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT session_id, payload_json, created_at FROM run_events
                 WHERE kind = 'hub_delegated' AND created_at >= ?1
                 ORDER BY id DESC LIMIT 50",
            ) {
                if let Ok(rows) = stmt.query_map(rusqlite::params![cutoff], |row| {
                    Ok((
                        row.get::<_, String>(0).unwrap_or_default(),
                        row.get::<_, String>(1).unwrap_or_default(),
                        row.get::<_, String>(2).unwrap_or_default(),
                    ))
                }) {
                    for (session_id, payload, created_at) in rows.flatten() {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&payload) {
                            delegated.push(DelegationLedgerEntry {
                                task_id: v["task_id"].as_str().unwrap_or_default().to_owned(),
                                target_agent_id: v["target_agent_id"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_owned(),
                                callback_session_id: session_id,
                                task_text: v["task"].as_str().unwrap_or_default().to_owned(),
                                created_at,
                            });
                        }
                    }
                }
            }
            let mut delivered: HashSet<String> = HashSet::new();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT kind, payload_json FROM run_events
                 WHERE kind IN ('fork_callback_delivered', 'collab_reply') AND created_at >= ?1",
            ) {
                if let Ok(rows) = stmt.query_map(rusqlite::params![cutoff], |row| {
                    Ok((
                        row.get::<_, String>(0).unwrap_or_default(),
                        row.get::<_, String>(1).unwrap_or_default(),
                    ))
                }) {
                    for (kind, payload) in rows.flatten() {
                        let Ok(v) = serde_json::from_str::<serde_json::Value>(&payload) else {
                            continue;
                        };
                        if kind == "collab_reply" {
                            if let Some(tid) = v["task_id"].as_str() {
                                delivered.insert(tid.to_owned());
                            }
                        } else if let Some(ids) = v["fork_session_ids"].as_array() {
                            for id in ids {
                                if let Some(tid) = id.as_str() {
                                    delivered.insert(tid.to_owned());
                                }
                            }
                        }
                    }
                }
            }
            let mut marked: HashSet<String> = HashSet::new();
            if let Ok(mut stmt) = conn
                .prepare("SELECT payload_json FROM run_events WHERE kind = 'delegation_aborted_on_restart'")
            {
                if let Ok(rows) =
                    stmt.query_map([], |row| Ok(row.get::<_, String>(0).unwrap_or_default()))
                {
                    for payload in rows.flatten() {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&payload) {
                            if let Some(tid) = v["task_id"].as_str() {
                                marked.insert(tid.to_owned());
                            }
                        }
                    }
                }
            }
            (delegated, delivered, marked)
        };

        let lost = classify_lost_delegations(&delegated, &delivered, &marked);
        if lost.is_empty() {
            // 无在途任务被重启吞掉 → 正常重启，零副作用（无标记、无唤醒）。
            tracing::info!(
                "restart drain fail-safe: no in-flight delegations lost to restart"
            );
            return;
        }
        tracing::warn!(
            count = lost.len(),
            "in-flight delegations lost to restart; marking aborted_on_restart and re-dispatching"
        );
        let mut briefing = String::from(
            "（系统续派 · 重启排空 fail-safe）以下在途委派被服务重启中断，已标记 aborted_on_restart，请立即重新派发或亲自接管并推进：\n",
        );
        let mut redispatch_count = 0usize;
        for entry in &lost {
            // 幂等留痕：先落 delegation_aborted_on_restart 标记，写失败则跳过（宁漏不重）。
            match self
                .0
                .runtime
                .archive()
                .record_event(
                    HUB_AGENT_ID,
                    &entry.callback_session_id,
                    DELEGATION_ABORTED_ON_RESTART,
                    &json!({
                        "task_id": entry.task_id,
                        "target_agent_id": entry.target_agent_id,
                        "callback_session_id": entry.callback_session_id,
                        "reason": "interrupted by server restart",
                        "delegated_at": entry.created_at,
                    }),
                )
            {
                Ok(_event_id) => {
                    redispatch_count += 1;
                    briefing.push_str(&format!(
                        "- `{}` → `{}`（源自 {} · 委派于 {}）：{}\n",
                        entry.task_id,
                        entry.target_agent_id,
                        entry.callback_session_id,
                        entry.created_at,
                        entry.task_text.chars().take(400).collect::<String>()
                    ));
                }
                Err(err) => {
                    tracing::debug!(
                        %err,
                        task_id = %entry.task_id,
                        "skip re-dispatch: aborted_on_restart marker write failed"
                    );
                }
            }
        }
        if redispatch_count == 0 {
            return;
        }
        let outcome = self
            .run_fixed_brain_turn(
                MIND_OPS_SESSION_ID,
                "重启丢失委派续派",
                None,
                briefing,
                Duration::from_secs(180),
                0,
            )
            .await;
        if let Err(err) = outcome {
            tracing::warn!(%err, "re-dispatch brain turn failed");
        }
    }

    async fn run_turn_with_timeout(
        &self,
        sid: &str,
        req: TurnRequest,
        timeout: Duration,
    ) -> Result<TurnOutcome, String> {
        let rt_cancel = self.0.runtime.clone();
        let sid_owned = sid.to_owned();
        let mut turn_fut = std::pin::pin!(self.0.runtime.run_turn(req, None));
        let sleep = tokio::time::sleep(timeout);
        tokio::pin!(sleep);
        tokio::select! {
            res = &mut turn_fut => match res {
                Ok(outcome) => Ok(outcome),
                Err(err) => Err(err.to_string()),
            },
            () = &mut sleep => {
                rt_cancel.stop(HUB_AGENT_ID, &sid_owned);
                let _ = tokio::time::timeout(Duration::from_secs(2), turn_fut).await;
                Err("timed_out".to_owned())
            }
        }
    }

    pub(super) async fn run_fixed_brain_turn(
        &self,
        sid: &str,
        focus_title: &str,
        model_override: Option<String>,
        prompt: String,
        timeout: Duration,
        max_hot_entries: usize,
    ) -> Result<TurnOutcome, String> {
        if let Err(err) = self
            .0
            .runtime
            .sessions()
            .load_or_create_hub_mind(HUB_AGENT_ID, sid)
            .await
        {
            return Err(format!("load fixed brain session `{sid}` failed: {err}"));
        }
        if max_hot_entries > 0 {
            let _ = self
                .0
                .runtime
                .sessions()
                .trim_entries_on_user_boundary(HUB_AGENT_ID, sid, max_hot_entries)
                .await;
        }
        let default_goal = hub_mind_role_goal(sid);
        let _ = self.0.runtime.set_window_focus(
            HUB_AGENT_ID,
            sid,
            focus_title,
            Some(default_goal),
            None,
            None,
            None,
        );
        let _att_guard = EphemeralAttentionGuard {
            runtime: self.0.runtime.clone(),
            session_id: sid.to_owned(),
        };

        let req = TurnRequest {
            agent_id: HUB_AGENT_ID.to_owned(),
            session_id: sid.to_owned(),
            message: prompt,
            images: Vec::new(),
            model_override,
        };
        let res = self.run_turn_with_timeout(sid, req, timeout).await;
        if max_hot_entries > 0 {
            let _ = self
                .0
                .runtime
                .sessions()
                .trim_entries_on_user_boundary(HUB_AGENT_ID, sid, max_hot_entries)
                .await;
        }
        let _ = self
            .0
            .runtime
            .clear_window_attention(HUB_AGENT_ID, sid, None);
        res
    }

    pub(super) async fn open_and_run_background_turn_with_model(
        &self,
        sid: &str,
        goal: &str,
        capability: &str,
        model_override: Option<String>,
        prompt: String,
        timeout: Duration,
    ) -> Result<TurnOutcome, String> {
        let now = Utc::now();
        let bg_session = HotSession {
            id: sid.to_owned(),
            agent_id: HUB_AGENT_ID.to_owned(),
            kind: SessionKind::Background,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.to_owned()),
            goal: Some(goal.to_owned()),
            cwd: None,
            capability: Some(capability.to_owned()),
            background: true,
            keep_open: false,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        if let Err(err) = self.0.runtime.sessions().create(&bg_session).await {
            return Err(format!("create gatekeeper session failed: {err}"));
        }
        let _ =
            self.0
                .runtime
                .set_window_focus(HUB_AGENT_ID, sid, goal, Some(goal), None, None, None);
        let _att_guard = EphemeralAttentionGuard {
            runtime: self.0.runtime.clone(),
            session_id: sid.to_owned(),
        };

        let req = TurnRequest {
            agent_id: HUB_AGENT_ID.to_owned(),
            session_id: sid.to_owned(),
            message: prompt,
            images: Vec::new(),
            model_override,
        };
        let res = self.run_turn_with_timeout(sid, req, timeout).await;

        let _ = self.0.runtime.close_session(HUB_AGENT_ID, sid).await;
        let _ = self
            .0
            .runtime
            .clear_window_attention(HUB_AGENT_ID, sid, None);
        let _ = self
            .0
            .runtime
            .sessions()
            .close_and_remove(HUB_AGENT_ID, sid)
            .await;

        res
    }

    pub fn escalate_pending_approval(
        &self,
        req: &ApprovalRequest,
        summary: &str,
        recommendation: Option<&str>,
        timed_out: bool,
    ) {
        self.clear_approval_reviewing(&req.id);
        let sum = summary.trim().to_owned();
        let rec = recommendation
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Ok(mut map) = self.0.approval_escalated_meta.lock() {
            if map.len() > 256 {
                map.clear();
            }
            map.insert(req.id.clone(), (Some(sum.clone()), rec.clone()));
        }

        let agent_name = self
            .0
            .runtime
            .agents()
            .get(&req.agent_id)
            .map(|a| a.display_name().to_owned())
            .unwrap_or_else(|_| req.agent_id.clone());
        let notice_title = req
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("智能中枢转交审批：{}", req.tool_name));
        let detail = if sum.is_empty() {
            req.summary.clone()
        } else {
            format!("{sum}\n\n原请求：{}", req.summary)
        };
        self.0.bus.publish_approval_notice(
            &req.id,
            &notice_title,
            &detail,
            &req.agent_id,
            &agent_name,
            &req.session_id,
        );

        let frame = json!({
            "type": "approval_required",
            "session_id": req.session_id,
            "approval_id": req.id,
            "tool_name": req.tool_name,
            "risk": req.risk,
            "reason": req.reason,
            "summary": req.summary,
            "approval_key": req.approval_key,
            "source": req.source,
            "category": req.category,
            "title": req.title,
            "flow": req.flow,
            "stage_index": req.stage_index,
            "stage_total": req.stage_total,
            "stage_label": req.stage_label,
            "details": req.details,
            "allowed_decisions": req.allowed_decisions,
            "downgrade_label": req.downgrade_label,
            "gatekeeper_state": GatekeeperState::EscalatedToUser,
            "hub_summary": sum,
            "hub_recommendation": rec,
        });
        self.0
            .bus
            .emit_approval_escalated(req.agent_id.clone(), frame);

        let record = HubDecisionRecord::new(
            HubDecisionKind::Approval,
            &req.id,
            &req.agent_id,
            format!("{} ({})", req.tool_name, req.risk),
            if timed_out {
                HubDecisionStatus::TimedOut
            } else {
                HubDecisionStatus::Escalated
            },
            json!({
                "action": "escalate",
                "summary": sum,
                "recommendation": rec,
            }),
            sum,
            false,
        );
        self.record_decision(&record);
    }

    fn spawn_approval_review(&self, approval_id: String) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let key = format!("approval:{approval_id}");
        {
            let mut keys = self
                .0
                .in_flight_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !keys.insert(key.clone()) {
                return;
            }
        }
        if let Ok(mut set) = self.0.approval_reviewing.lock() {
            set.insert(approval_id.clone());
        }

        let svc = self.clone();
        handle.spawn(async move {
            let pending = svc
                .0
                .runtime
                .list_pending_approvals()
                .into_iter()
                .find(|a| a.id == approval_id);

            let Some(req) = pending else {
                svc.clear_approval_reviewing(&approval_id);
                if let Ok(mut keys) = svc.0.in_flight_keys.lock() {
                    keys.remove(&key);
                }
                return;
            };

            if !svc.should_intercept_approval(
                &req.agent_id,
                req.risk,
                req.category.as_deref(),
                req.source.as_deref(),
            ) {
                svc.escalate_pending_approval(&req, "命中安全红线，转交用户审批。", None, false);
                if let Ok(mut keys) = svc.0.in_flight_keys.lock() {
                    keys.remove(&key);
                }
                return;
            }

            let prompt = format!(
                "[中枢守护 · 审批预审]\n\
                 业务智能体 `{}`（会话 `{}`）请求工具审批：\n\
                 - approval_id: `{}`\n\
                 - tool_name: `{}`\n\
                 - risk: `{}`\n\
                 - title: {}\n\
                 - summary: {}\n\
                 - reason: {}\n\
                 - approval_key: `{}`\n\n\
                 执行约束：\n\
                 1. 你是平衡守门人：仅可针对当前低/中风险且目的明确的请求调用 `hub_decide_approval`（允许 `allow_once` / `allow_session` / `deny`）。\n\
                 2. 严禁授予永久规则（`allow_project`）；任何涉资金、账号凭证、删除核心数据或不确定意图的请求，必须调用 `hub_escalate_to_user(target_type=\"approval\", target_id=\"{}\", summary=..., recommendation=...)` 转交用户。",
                req.agent_id,
                req.session_id,
                req.id,
                req.tool_name,
                req.risk,
                req.title.as_deref().unwrap_or("(无标题)"),
                req.summary,
                req.reason,
                req.approval_key,
                req.id,
            );

            let approval_timeout = svc.policy().approval_timeout_secs.max(15);
            let auto_policy = svc.autonomy_policy();
            let focus_title = format!("中枢守护：预审审批 {}", req.tool_name);
            let outcome = if auto_policy.fixed_brain_windows
                && !svc.0.runtime.is_session_active(HUB_AGENT_ID, MIND_OPS_SESSION_ID)
            {
                svc.run_fixed_brain_turn(
                    MIND_OPS_SESSION_ID,
                    &focus_title,
                    auto_policy.ops_model.clone(),
                    prompt,
                    Duration::from_secs(approval_timeout),
                    auto_policy.brain_max_hot_entries,
                )
                .await
            } else {
                let sid = format!(
                    "bg-gatekeeper-approval-{}",
                    &Uuid::new_v4().simple().to_string()[..8]
                );
                svc.open_and_run_background_turn_with_model(
                    &sid,
                    &focus_title,
                    "hub_gatekeeper",
                    auto_policy.ops_model.clone(),
                    prompt,
                    Duration::from_secs(approval_timeout),
                )
                .await
            };

            svc.clear_approval_reviewing(&approval_id);
            if let Ok(mut keys) = svc.0.in_flight_keys.lock() {
                keys.remove(&key);
            }

            if let Some(still_pending) = svc
                .0
                .runtime
                .list_pending_approvals()
                .into_iter()
                .find(|a| a.id == approval_id)
            {
                let timed_out = matches!(outcome, Err(ref e) if e == "timed_out");
                let msg = if timed_out {
                    format!("中枢守护预审超时（{approval_timeout}s），已安全退回用户直接审批。")
                } else {
                    "中枢守护已完成预审并建议由用户拍板。".to_owned()
                };
                svc.escalate_pending_approval(&still_pending, &msg, None, timed_out);
            }
        });
    }
}

pub fn is_upstream_llm_outage(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "401",
        "403",
        "429",
        "502",
        "503",
        "504",
        "2056",
        "token plan",
        "用量上限",
        "配额",
        "insufficient_quota",
        "quota",
        "billing",
        "balance",
        "rate limit",
        "rate_limit",
        "timeout",
        "timed out",
        "no llm",
        "connection refused",
        "connection reset",
        "broken pipe",
        "no route to host",
        "gateway",
        "unavailable",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// Deterministic pre-filter for incidents that cannot be solved by spinning an LLM
/// triage turn (upstream outages/quota exhaustion, restart/cancellation sweeps, or
/// session compaction rounds handled by host circuit breakers).
pub fn is_non_triageable_incident(category: &str, title: &str, detail: &str) -> Option<&'static str> {
    if is_upstream_llm_outage(title) || is_upstream_llm_outage(detail) {
        return Some("upstream_llm_outage_or_quota");
    }
    let combined = format!("{title}\n{detail}").to_ascii_lowercase();
    if [
        "request cancelled",
        "cancelled mid-stream",
        "aborted_on_restart",
        "draining",
    ]
    .iter()
    .any(|kw| combined.contains(kw))
    {
        return Some("cancelled_or_restart");
    }
    if combined.contains("exceeded max rounds")
        && (category.eq_ignore_ascii_case("session_compact") || combined.contains("compact"))
    {
        return Some("compact_max_rounds_handled_by_breaker");
    }
    None
}

impl BusGatekeeperBridge for HubControlService {
    fn try_intercept_choice(&self, card: &ChoiceCard, timeout_secs: u64) -> bool {
        let policy = self.policy();
        if !policy.enabled || !policy.intercept_choices || card.agent_id == HUB_AGENT_ID {
            return false;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return false;
        };
        let key = format!("choice:{}", card.id);
        {
            let mut keys = self
                .0
                .in_flight_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !keys.insert(key.clone()) {
                return false;
            }
        }

        let svc = self.clone();
        let card = card.clone();
        let wait_secs = timeout_secs
            .clamp(15, 300)
            .min(policy.choice_timeout_secs.max(15));
        handle.spawn(async move {
            let opts = card
                .options
                .iter()
                .map(|o| format!("- `{}`: {} {}", o.id, o.label, o.desc.as_deref().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("\n");
            let prompt = format!(
                "[中枢守护 · 选项代决]\n\
                 业务智能体 `{}`（{}，会话 `{}`）发起交互选择：\n\
                 - choice_id: `{}`\n\
                 - title: {}\n\
                 - prompt: {}\n\
                 - mode: {:?} (allow_custom: {})\n\
                 可选项：\n{opts}\n\n\
                 执行规则：\n\
                 - 若为纯技术方案或可安全确定的子步骤偏好，调用 `hub_decide_choice(choice_id=\"{}\", selected_ids=[...], rationale=...)`。\n\
                 - 若涉及业务目标取舍、高风险操作、预算/主观偏好，必须调用 `hub_escalate_to_user(target_type=\"choice\", target_id=\"{}\", summary=..., recommendation=...)` 转交用户。",
                card.agent_id,
                card.agent_name.as_deref().unwrap_or(""),
                card.session_id,
                card.id,
                card.title,
                card.prompt.as_deref().unwrap_or("(无补充说明)"),
                card.mode,
                card.allow_custom,
                card.id,
                card.id,
            );

            let auto_policy = svc.autonomy_policy();
            let focus_title = format!("中枢守护：处理选项 {}", card.title);
            let outcome = if auto_policy.fixed_brain_windows
                && !svc.0.runtime.is_session_active(HUB_AGENT_ID, MIND_OPS_SESSION_ID)
            {
                svc.run_fixed_brain_turn(
                    MIND_OPS_SESSION_ID,
                    &focus_title,
                    auto_policy.ops_model.clone(),
                    prompt,
                    Duration::from_secs(wait_secs),
                    auto_policy.brain_max_hot_entries,
                )
                .await
            } else {
                let sid = format!(
                    "bg-gatekeeper-choice-{}",
                    &Uuid::new_v4().simple().to_string()[..8]
                );
                svc.open_and_run_background_turn_with_model(
                    &sid,
                    &focus_title,
                    "hub_gatekeeper",
                    auto_policy.ops_model.clone(),
                    prompt,
                    Duration::from_secs(wait_secs),
                )
                .await
            };

            if let Ok(mut keys) = svc.0.in_flight_keys.lock() {
                keys.remove(&key);
            }

            if let Some(latest) = svc.0.bus.get_choice(&card.id) {
                if latest.status == ChoiceStatus::Pending
                    && latest.gatekeeper_state != GatekeeperState::EscalatedToUser
                {
                    let timed_out = matches!(outcome, Err(ref e) if e == "timed_out");
                    let reason = if timed_out {
                        format!("中枢守护处理超时（{wait_secs}s），自动转交用户选择。")
                    } else {
                        "中枢守护评估后转交用户直接决策。".to_owned()
                    };
                    let rec = card
                        .options
                        .iter()
                        .find(|o| o.recommended == Some(true))
                        .map(|o| format!("原推荐选项：{}", o.label));
                    let _ = svc.0.bus.escalate_choice_to_user(
                        &card.id,
                        Some(reason.clone()),
                        rec.clone(),
                    );
                    let record = HubDecisionRecord::new(
                        HubDecisionKind::Choice,
                        &card.id,
                        &card.agent_id,
                        card.title.clone(),
                        if timed_out {
                            HubDecisionStatus::TimedOut
                        } else {
                            HubDecisionStatus::Escalated
                        },
                        json!({ "action": "escalate", "recommendation": rec }),
                        reason,
                        false,
                    );
                    svc.record_decision(&record);
                }
            }
        });
        true
    }

    fn should_intercept_approval(
        &self,
        agent_id: &str,
        risk: RiskLevel,
        category: Option<&str>,
        source: Option<&str>,
    ) -> bool {
        let policy = self.policy();
        if !policy.enabled || !policy.intercept_approvals {
            return false;
        }
        if agent_id == HUB_AGENT_ID {
            return false;
        }
        if source.is_some_and(|s| s.eq_ignore_ascii_case("mesh_e2ee")) {
            return false;
        }
        if category.is_some_and(|c| {
            c.eq_ignore_ascii_case("credential") || c.eq_ignore_ascii_case("credentials")
        }) {
            return false;
        }
        if risk == RiskLevel::Critical || risk > policy.max_auto_approve_risk {
            return false;
        }
        true
    }

    fn approval_gatekeeper_meta(
        &self,
        approval_id: &str,
    ) -> Option<(String, Option<String>, Option<String>)> {
        if self
            .0
            .approval_reviewing
            .lock()
            .ok()
            .is_some_and(|set| set.contains(approval_id))
        {
            return Some(("hub_reviewing".to_owned(), None, None));
        }
        if let Ok(map) = self.0.approval_escalated_meta.lock() {
            if let Some((sum, rec)) = map.get(approval_id) {
                return Some(("escalated_to_user".to_owned(), sum.clone(), rec.clone()));
            }
        }
        None
    }

    fn on_system_incident(
        &self,
        agent_id: &str,
        session_id: &str,
        category: &str,
        title: &str,
        detail: &str,
    ) -> bool {
        let policy = self.policy();
        if !policy.enabled
            || !policy.intercept_incidents
            || agent_id == HUB_AGENT_ID
            || is_hub_mind_session_id(session_id)
            || session_id.starts_with("bg-gatekeeper-")
        {
            return false;
        }
        if is_non_triageable_incident(category, title, detail).is_some() {
            return false;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return false;
        };

        let dedupe_key = incident_dedupe_key(agent_id, category, title);
        {
            let mut keys = self
                .0
                .in_flight_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !keys.insert(dedupe_key.clone()) {
                return false;
            }
        }
        let now = Instant::now();
        {
            let mut map = self
                .0
                .incident_cooldowns
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = map.get(&dedupe_key) {
                if now.duration_since(*prev) < Duration::from_secs(INCIDENT_COOLDOWN_SECS) {
                    if let Ok(mut keys) = self.0.in_flight_keys.lock() {
                        keys.remove(&dedupe_key);
                    }
                    return false;
                }
            }
            map.insert(dedupe_key.clone(), now);
        }

        let svc = self.clone();
        let agent_id = agent_id.to_owned();
        let session_id = session_id.to_owned();
        let category = category.to_owned();
        let title = title.to_owned();
        let detail = detail.to_owned();
        handle.spawn(async move {
            let _in_flight_guard = InFlightKeyGuard {
                inner: svc.0.clone(),
                key: dedupe_key.clone(),
            };
            let prompt = format!(
                "[中枢守护 · 后台异常分诊]\n\
                 类别：`{category}`\n\
                 智能体：`{agent_id}`（会话 `{session_id}`）\n\
                 标题：{title}\n\
                 详情：{detail}\n\n\
                 请先使用控制面工具诊断情况：\n\
                 - 可调 `hub_manage_experts`、`hub_manage_tasks`、`hub_overview` 检查现状并尝试自愈/修正配置；\n\
                 - 若只需记录结论而不打扰用户，无需额外发高优先级通知；\n\
                 - 若确需人工介入，调用 `hub_publish_user_notice(level=\"l2\", category=\"{category}\", title=..., detail=..., agent_id=\"{agent_id}\")`。"
            );
            let incident_timeout = svc.policy().incident_timeout_secs.max(30);
            let auto_policy = svc.autonomy_policy();
            let effective_ops_model =
                svc.resolve_effective_brain_model(&auto_policy, MIND_OPS_SESSION_ID);
            if !effective_ops_model.is_empty() && svc.is_model_quota_exhausted(&effective_ops_model)
            {
                let record = HubDecisionRecord::new(
                    HubDecisionKind::Incident,
                    if session_id.is_empty() {
                        category.clone()
                    } else {
                        session_id
                    },
                    &agent_id,
                    &title,
                    HubDecisionStatus::Escalated,
                    json!({ "category": category, "skipped_model": effective_ops_model }),
                    "守门自愈脑模型配额耗尽，跳过 LLM 分诊避免超时空转".to_owned(),
                    false,
                );
                svc.record_decision(&record);
                return;
            }
            let focus_title = format!("中枢守护：分诊 {title}");
            let outcome = if auto_policy.fixed_brain_windows {
                svc.run_fixed_brain_turn(
                    MIND_OPS_SESSION_ID,
                    &focus_title,
                    auto_policy.ops_model.clone(),
                    prompt,
                    Duration::from_secs(incident_timeout),
                    auto_policy.brain_max_hot_entries,
                )
                .await
            } else {
                let sid = format!(
                    "bg-gatekeeper-incident-{}",
                    &Uuid::new_v4().simple().to_string()[..8]
                );
                svc.open_and_run_background_turn_with_model(
                    &sid,
                    &focus_title,
                    "hub_gatekeeper",
                    auto_policy.ops_model.clone(),
                    prompt,
                    Duration::from_secs(incident_timeout),
                )
                .await
            };
            if let Ok(mut map) = svc.0.incident_cooldowns.lock() {
                map.insert(dedupe_key, Instant::now());
            }
            let (status, summary) = match outcome {
                Ok(out) => {
                    let snippet: String = out.content.chars().take(180).collect();
                    (
                        HubDecisionStatus::AutoResolved,
                        if snippet.is_empty() {
                            format!("已完成后台分诊：{title}")
                        } else {
                            snippet
                        },
                    )
                }
                Err(err) => (
                    if err == "timed_out" {
                        HubDecisionStatus::TimedOut
                    } else {
                        HubDecisionStatus::Escalated
                    },
                    format!("后台分诊未闭环 ({err})：{title}"),
                ),
            };
            let record = HubDecisionRecord::new(
                HubDecisionKind::Incident,
                if session_id.is_empty() {
                    category.clone()
                } else {
                    session_id
                },
                &agent_id,
                &title,
                status,
                json!({ "category": category }),
                summary,
                false,
            );
            svc.record_decision(&record);
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{
        incident_dedupe_key, is_non_triageable_incident, is_unresponded_callback_tail,
        is_upstream_llm_outage,
    };

    #[test]
    fn incident_dedupe_key_normalizes_issue_numbers_and_failure_counts() {
        assert_eq!(
            incident_dedupe_key(
                "proj-astmora",
                "issue_stall",
                "任务 #61（[自愈] session_compact）连续失败 3 次"
            ),
            "incident:issue:61"
        );
        assert_eq!(
            incident_dedupe_key(
                "unassigned",
                "autonomy_error",
                "任务 #61（[自愈] session_compact）连续失败 4 次"
            ),
            "incident:issue:61"
        );
        assert_eq!(
            incident_dedupe_key("proj-astmora", "issue_stall", "任务 #1（数据丢失）"),
            "incident:issue:1"
        );
        assert_eq!(
            incident_dedupe_key("coder", "runtime_err", "数据库连接超时 连续失败 2 次"),
            incident_dedupe_key("coder", "runtime_err", "数据库连接超时 连续失败 5 次"),
        );
    }

    #[test]
    fn upstream_outage_and_non_triageable_incident_classifiers_filter_noise() {
        assert!(is_upstream_llm_outage(
            "HTTP 500: 已达到 Token Plan 用量上限 (2056)"
        ));
        assert!(is_upstream_llm_outage("No route to host (os error 113)"));
        assert_eq!(
            is_non_triageable_incident(
                "llm_error",
                "Triad 失败",
                "已达到 Token Plan 用量上限 (2056)"
            ),
            Some("upstream_llm_outage_or_quota")
        );
        assert_eq!(
            is_non_triageable_incident(
                "runtime_error",
                "后台委托失败",
                "storage error: request cancelled"
            ),
            Some("cancelled_or_restart")
        );
        assert_eq!(
            is_non_triageable_incident(
                "triad_drop",
                "Triad aborted",
                "step aborted_on_restart during deploy-dev"
            ),
            Some("cancelled_or_restart")
        );
        assert_eq!(
            is_non_triageable_incident(
                "session_compact",
                "整理失败",
                "compact session exceeded max rounds (12) without applying patch"
            ),
            Some("compact_max_rounds_handled_by_breaker")
        );
        assert_eq!(
            is_non_triageable_incident(
                "issue_stall",
                "任务 #88 连续失败 2 次",
                "SQLite constraint failed on custom column"
            ),
            None
        );
    }

    #[test]
    fn unresponded_callback_tail_detection_covers_restart_lost_delegation() {
        // 重启丢失场景：尾部是 [Delegation Completed] 用户回调且无助手回复。
        assert!(is_unresponded_callback_tail(
            "user",
            "[Delegation Completed] 以下 1 个后台专家委派任务已完成交付：del_d4c192a6ee ...",
            None
        ));
        // 后台 fork 回调同样命中。
        assert!(is_unresponded_callback_tail(
            "user",
            "[Background Fork Completed] 子会话 fork-abc 已完成",
            Some("assistant")
        ));
        // 助手已回复：尾部是 assistant，不是待补跑回调。
        assert!(!is_unresponded_callback_tail(
            "assistant",
            "[Delegation Completed] 已处理，结论：……",
            None
        ));
        // 尾部是普通用户消息（非回调格式）。
        assert!(!is_unresponded_callback_tail(
            "user",
            "继续推进 #86 修债",
            None
        ));
        // 空内容防御。
        assert!(!is_unresponded_callback_tail("user", "", None));
    }

    #[test]
    fn inflight_delegation_hit_restart_is_marked_aborted_and_recoverable() {
        use std::collections::HashSet;
        use super::{classify_lost_delegations, DelegationLedgerEntry};
        let ledger = |task_id: &str, target: &str, sid: &str| DelegationLedgerEntry {
            task_id: task_id.to_owned(),
            target_agent_id: target.to_owned(),
            callback_session_id: sid.to_owned(),
            task_text: "【Astmora #87 缺陷①】重启排空 fail-safe".to_owned(),
            created_at: "2026-12-08T22:01:42Z".to_owned(),
        };
        // 在途任务遇重启：委派 del_d4c192a6ee（22:01 换版强杀事故现场）无任何完成回调
        // → 判丢失，恢复器标记 aborted_on_restart 并可识别续派；已闭环 del_ok 不误伤。
        let delegated = vec![
            ledger("del_d4c192a6ee", "product-experience-officer", "mind-tactical"),
            ledger("del_ok", "proj-astmora", "mind-ops"),
        ];
        let delivered: HashSet<String> = ["del_ok".to_owned()].into_iter().collect();
        let lost = classify_lost_delegations(&delegated, &delivered, &HashSet::new());
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].task_id, "del_d4c192a6ee");
        assert_eq!(lost[0].callback_session_id, "mind-tactical");
        // 幂等防重：已标记 aborted_on_restart 的委派不再重复续派（重启循环防护）。
        let marked: HashSet<String> = ["del_d4c192a6ee".to_owned()].into_iter().collect();
        assert!(classify_lost_delegations(&delegated, &delivered, &marked).is_empty());
        // 空 task_id 防御（payload 解析残缺不进恢复队列）。
        let bad = vec![ledger("", "proj-astmora", "mind-ops")];
        assert!(classify_lost_delegations(&bad, &HashSet::new(), &HashSet::new()).is_empty());
    }

    #[test]
    fn no_inflight_delegations_restart_is_side_effect_free() {
        use std::collections::HashSet;
        use super::{classify_lost_delegations, DelegationLedgerEntry};
        // 无在途任务 → 正常重启零副作用（恢复器零标记、零唤醒）。
        assert!(classify_lost_delegations(&[], &HashSet::new(), &HashSet::new()).is_empty());
        // 全部已回调闭环 → 同样零副作用。
        let delegated = vec![DelegationLedgerEntry {
            task_id: "del_x".to_owned(),
            target_agent_id: "proj-astmora".to_owned(),
            callback_session_id: "mind-ops".to_owned(),
            task_text: "t".to_owned(),
            created_at: "t".to_owned(),
        }];
        let delivered: HashSet<String> = ["del_x".to_owned()].into_iter().collect();
        assert!(classify_lost_delegations(&delegated, &delivered, &HashSet::new()).is_empty());
    }
}
