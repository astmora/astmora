pub mod choices;
pub mod notices;
pub mod voice_call;

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::{
    domain::{AgentConfig, DomainError, SessionKind, SharedSqlite, HUB_AGENT_ID},
    llm::ToolDefinition,
    runtime::{
        BroadcastEvent, RiskLevel, Runtime, RuntimeEvent, ToolContext, ToolExecutionOutput,
        ToolProvider, ToolSafetyClass,
    },
};

pub use choices::{
    ChoiceBroker, ChoiceCard, ChoiceDelivery, ChoiceError, ChoiceListResponse, ChoiceMode,
    ChoiceOption, ChoiceStatus, GatekeeperState, NewChoiceCard,
};
pub use notices::{
    AttentionLevel, NewNotice, ServiceNotice, ServiceNoticeLevel, ServiceNoticeList,
    ServiceNoticeStore,
};
pub use voice_call::{
    NewPetProactiveCue, NewVoiceCall, PetProactiveCue, VoiceCallBroker, VoiceCallInvite,
    VoiceCallKind, VoiceCallStatus, VoiceCallUrgency, DEFAULT_CALL_TIMEOUT_SECS,
    MAX_CALL_TIMEOUT_SECS, MIN_CALL_TIMEOUT_SECS,
};

const DEFAULT_CHOICE_TIMEOUT_SECS: u64 = 300;
const MIN_CHOICE_TIMEOUT_SECS: u64 = 1;
const MAX_CHOICE_TIMEOUT_SECS: u64 = 3600;
const BUS_CHANNEL_CAPACITY: usize = 256;

/// Live workbench bus events pushed to all connected WebSocket clients (`/ws`).
#[derive(Clone, Debug)]
pub enum BusSignal {
    Choice {
        event: &'static str,
        id: String,
        status: ChoiceStatus,
        choice: Box<ChoiceCard>,
    },
    ServiceNotices {
        unread_count: usize,
    },
    ApprovalEscalated {
        agent_id: String,
        approval: Value,
    },
    HubGatekeeperUpdated,
    HubBrainsUpdated {
        payload: Value,
    },
    WorkTasksUpdated {
        payload: Value,
    },
    VoiceCall {
        event: &'static str,
        call: Box<VoiceCallInvite>,
    },
    /// Desktop-pet-only proactive spoken cue (consumed by `/api/live-control/ws`, ignored on `/ws`).
    PetProactive {
        cue: Box<PetProactiveCue>,
    },
    DeviceControl {
        payload: Value,
    },
    ExternalVoiceState {
        active: bool,
    },
    RobotProfileUpdated {
        payload: Value,
    },
    NoticePublished {
        notice: Box<ServiceNotice>,
    },
}

/// Optional gatekeeper bridge attached by `HubControlService` to intercept specialist choices,
/// low/medium approvals, and background incidents before bothering the user.
pub trait BusGatekeeperBridge: Send + Sync {
    fn try_intercept_choice(&self, card: &ChoiceCard, timeout_secs: u64) -> bool;
    fn should_intercept_approval(
        &self,
        agent_id: &str,
        risk: RiskLevel,
        approval_key: Option<&str>,
        category: Option<&str>,
        source: Option<&str>,
    ) -> bool;
    fn on_system_incident(
        &self,
        agent_id: &str,
        session_id: &str,
        category: &str,
        title: &str,
        detail: &str,
    ) -> bool;
    fn approval_gatekeeper_meta(
        &self,
        _approval_id: &str,
    ) -> Option<(String, Option<String>, Option<String>)> {
        None
    }
}

/// Multi-client Workbench Attention Bus uniting:
/// 1. Persistent `L0`–`L3` Service Notices (`service_notices` table on `SharedSqlite`),
/// 2. Blocking interactive `ask_choice` Choice Cards (`ChoiceBroker`),
/// 3. Live cross-client WebSocket signal fan-out (`BusSignal`),
/// 4. First-party `astmora-core` `ToolProvider` plugin (`ask_choice` + `notify_user`).
#[derive(Clone)]
pub struct AttentionBus {
    notices: ServiceNoticeStore,
    choices: ChoiceBroker,
    voice_calls: VoiceCallBroker,
    signals: broadcast::Sender<BusSignal>,
    approval_notices: Arc<Mutex<HashMap<String, String>>>,
    credential_notices: Arc<Mutex<HashMap<String, String>>>,
    gatekeeper: Arc<Mutex<Option<Arc<dyn BusGatekeeperBridge>>>>,
    external_voice_sessions: Arc<AtomicUsize>,
}

/// RAII guard tracking an active non-pet voice call (`/api/voice/session` from Workbench/Web/App)
/// so the desktop pet automatically mutes its background wake mic while the user is in a call.
pub struct ExternalVoiceGuard {
    bus: AttentionBus,
}

impl Drop for ExternalVoiceGuard {
    fn drop(&mut self) {
        let prev = self
            .bus
            .external_voice_sessions
            .fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            let _ = self
                .bus
                .signals
                .send(BusSignal::ExternalVoiceState { active: false });
        }
    }
}

impl AttentionBus {
    pub fn from_shared(db: SharedSqlite) -> Result<Self, DomainError> {
        let notices = ServiceNoticeStore::from_shared(db)?;
        let (signals, _) = broadcast::channel(BUS_CHANNEL_CAPACITY);
        Ok(Self {
            notices,
            choices: ChoiceBroker::new(),
            voice_calls: VoiceCallBroker::new(),
            signals,
            approval_notices: Arc::new(Mutex::new(HashMap::new())),
            credential_notices: Arc::new(Mutex::new(HashMap::new())),
            gatekeeper: Arc::new(Mutex::new(None)),
            external_voice_sessions: Arc::new(AtomicUsize::new(0)),
        })
    }

    pub fn in_memory() -> Result<Self, DomainError> {
        let notices = ServiceNoticeStore::open_in_memory()?;
        let (signals, _) = broadcast::channel(BUS_CHANNEL_CAPACITY);
        Ok(Self {
            notices,
            choices: ChoiceBroker::new(),
            voice_calls: VoiceCallBroker::new(),
            signals,
            approval_notices: Arc::new(Mutex::new(HashMap::new())),
            credential_notices: Arc::new(Mutex::new(HashMap::new())),
            gatekeeper: Arc::new(Mutex::new(None)),
            external_voice_sessions: Arc::new(AtomicUsize::new(0)),
        })
    }

    pub fn enter_external_voice_session(&self) -> ExternalVoiceGuard {
        let prev = self.external_voice_sessions.fetch_add(1, Ordering::SeqCst);
        if prev == 0 {
            let _ = self
                .signals
                .send(BusSignal::ExternalVoiceState { active: true });
        }
        ExternalVoiceGuard { bus: self.clone() }
    }

    pub fn has_active_external_voice_session(&self) -> bool {
        self.external_voice_sessions.load(Ordering::SeqCst) > 0
    }

    pub fn emit_robot_profile(&self, payload: Value) {
        let _ = self
            .signals
            .send(BusSignal::RobotProfileUpdated { payload });
    }

    pub fn voice_calls(&self) -> &VoiceCallBroker {
        &self.voice_calls
    }

    /// Emit a desktop-pet-only proactive speech cue without initiating a cross-device `voice_call`.
    /// Only `/api/live-control/ws` forwards this signal; `/ws` (Android/Web) ignores it so mobile
    /// devices never ring or pop up `IncomingCallActivity` on ambient check-ins or companion notices.
    pub fn emit_pet_proactive(&self, req: NewPetProactiveCue) -> PetProactiveCue {
        let cue = PetProactiveCue::from_new(req);
        let _ = self.signals.send(BusSignal::PetProactive {
            cue: Box::new(cue.clone()),
        });
        cue
    }

    /// Initiate a proactive outbound voice call to the owner's connected devices (Android/Web/Desktop).
    pub fn initiate_voice_call(&self, req: NewVoiceCall) -> VoiceCallInvite {
        let call = self.voice_calls.create(req);
        let _ = self.signals.send(BusSignal::VoiceCall {
            event: "ringing",
            call: Box::new(call.clone()),
        });

        let bus_clone = self.clone();
        let call_id = call.call_id.clone();
        let wait = self.voice_calls.timeout_duration(&call);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                tokio::time::sleep(wait).await;
                if let Some(updated) = bus_clone.voice_calls.transition(
                    &call_id,
                    VoiceCallStatus::Missed,
                    Some("timeout".to_owned()),
                ) {
                    if updated.status == VoiceCallStatus::Missed {
                        let _ = bus_clone.signals.send(BusSignal::VoiceCall {
                            event: "missed",
                            call: Box::new(updated.clone()),
                        });
                        let _ = bus_clone.publish_notice(NewNotice {
                            level: ServiceNoticeLevel::Warning,
                            attention_level: AttentionLevel::L2,
                            category: "voice_call".to_owned(),
                            title: format!("未接语音来电 · {}", updated.agent_name),
                            detail: if updated.opening_line.is_empty() {
                                updated.reason.clone()
                            } else {
                                format!("{}：{}", updated.reason, updated.opening_line)
                            },
                            agent_id: updated.agent_id.clone(),
                            agent_name: updated.agent_name.clone(),
                            session_id: updated.session_id.clone(),
                            deduplicate: false,
                        });
                    }
                }
            });
        }
        call
    }

    /// Respond to a ringing voice call (`answered` | `declined` | `cancelled`) and broadcast stop-ringing.
    pub fn respond_voice_call(
        &self,
        call_id: &str,
        next_status: VoiceCallStatus,
        resolved_by: Option<String>,
    ) -> Option<VoiceCallInvite> {
        let updated = self
            .voice_calls
            .transition(call_id, next_status, resolved_by)?;
        let event = match updated.status {
            VoiceCallStatus::Answered => "answered",
            VoiceCallStatus::Declined => "declined",
            VoiceCallStatus::Missed => "missed",
            VoiceCallStatus::Cancelled => "cancelled",
            VoiceCallStatus::Ringing => "ringing",
        };
        let _ = self.signals.send(BusSignal::VoiceCall {
            event,
            call: Box::new(updated.clone()),
        });
        Some(updated)
    }

    pub fn attach_gatekeeper(&self, bridge: Arc<dyn BusGatekeeperBridge>) {
        if let Ok(mut guard) = self.gatekeeper.lock() {
            *guard = Some(bridge);
        }
    }

    fn attached_gatekeeper(&self) -> Option<Arc<dyn BusGatekeeperBridge>> {
        self.gatekeeper.lock().ok().and_then(|guard| guard.clone())
    }

    pub fn emit_approval_escalated(&self, agent_id: String, approval: Value) {
        let _ = self
            .signals
            .send(BusSignal::ApprovalEscalated { agent_id, approval });
    }

    pub fn emit_gatekeeper_updated(&self) {
        let _ = self.signals.send(BusSignal::HubGatekeeperUpdated);
    }

    pub fn emit_hub_brains_updated(&self, payload: Value) {
        let _ = self
            .signals
            .send(BusSignal::HubBrainsUpdated { payload });
    }

    pub fn emit_work_tasks_updated(&self, payload: Value) {
        let _ = self
            .signals
            .send(BusSignal::WorkTasksUpdated { payload });
    }

    pub fn emit_device_control(&self, payload: Value) {
        let _ = self.signals.send(BusSignal::DeviceControl { payload });
    }

    pub fn should_intercept_approval(
        &self,
        agent_id: &str,
        risk: RiskLevel,
        approval_key: Option<&str>,
        category: Option<&str>,
        source: Option<&str>,
    ) -> bool {
        self.attached_gatekeeper().is_some_and(|gk| {
            gk.should_intercept_approval(agent_id, risk, approval_key, category, source)
        })
    }

    pub fn approval_gatekeeper_meta(
        &self,
        approval_id: &str,
    ) -> Option<(String, Option<String>, Option<String>)> {
        self.attached_gatekeeper()
            .and_then(|gk| gk.approval_gatekeeper_meta(approval_id))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BusSignal> {
        self.signals.subscribe()
    }

    pub fn publish_notice(&self, notice: NewNotice) -> Result<ServiceNotice, DomainError> {
        let (saved, unread_count) = self.notices.publish(notice)?;
        let _ = self
            .signals
            .send(BusSignal::ServiceNotices { unread_count });
        let _ = self.signals.send(BusSignal::NoticePublished {
            notice: Box::new(saved.clone()),
        });
        Ok(saved)
    }

    pub fn list_notices(&self, limit: usize) -> Result<ServiceNoticeList, DomainError> {
        self.notices.list(limit)
    }

    pub fn mark_notices_read(
        &self,
        ids: &[String],
        all: bool,
    ) -> Result<(usize, usize), DomainError> {
        let (updated, unread_count) = self.notices.mark_read(ids, all)?;
        if updated > 0 {
            let _ = self
                .signals
                .send(BusSignal::ServiceNotices { unread_count });
        }
        Ok((updated, unread_count))
    }

    pub fn delete_notice(&self, id: &str) -> Result<(bool, usize), DomainError> {
        let (deleted, unread_count) = self.notices.delete(id)?;
        if deleted {
            let _ = self
                .signals
                .send(BusSignal::ServiceNotices { unread_count });
        }
        Ok((deleted, unread_count))
    }

    pub fn clear_notices(&self, only_read: bool) -> Result<(usize, usize), DomainError> {
        let (removed, unread_count) = self.notices.clear(only_read)?;
        if removed > 0 {
            let _ = self
                .signals
                .send(BusSignal::ServiceNotices { unread_count });
        }
        Ok((removed, unread_count))
    }

    pub fn unread_notice_count(&self) -> usize {
        self.notices.unread_count().unwrap_or(0)
    }

    pub fn list_choices(
        &self,
        agent: Option<&str>,
        session: Option<&str>,
        pending_only: bool,
    ) -> ChoiceListResponse {
        self.choices
            .list_with_options(agent, session, pending_only, false)
    }

    pub fn list_choices_with_options(
        &self,
        agent: Option<&str>,
        session: Option<&str>,
        pending_only: bool,
        include_hub_reviewing: bool,
    ) -> ChoiceListResponse {
        self.choices
            .list_with_options(agent, session, pending_only, include_hub_reviewing)
    }

    pub fn get_choice(&self, id: &str) -> Option<ChoiceCard> {
        self.choices.get(id)
    }

    pub fn answer_choice(
        &self,
        id: &str,
        selected_ids: Vec<String>,
        custom_text: Option<String>,
    ) -> Result<ChoiceCard, ChoiceError> {
        self.answer_choice_by(id, selected_ids, custom_text, "user")
    }

    pub fn answer_choice_by(
        &self,
        id: &str,
        selected_ids: Vec<String>,
        custom_text: Option<String>,
        resolved_by: &str,
    ) -> Result<ChoiceCard, ChoiceError> {
        let (card, linked_notice_id) =
            self.choices
                .answer_by(id, selected_ids, custom_text, resolved_by)?;
        self.resolve_linked_notice(linked_notice_id);
        let _ = self.signals.send(BusSignal::Choice {
            event: "updated",
            id: card.id.clone(),
            status: card.status,
            choice: Box::new(card.clone()),
        });
        if resolved_by == HUB_AGENT_ID {
            let _ = self.signals.send(BusSignal::HubGatekeeperUpdated);
        }
        Ok(card)
    }

    pub fn escalate_choice_to_user(
        &self,
        id: &str,
        hub_summary: Option<String>,
        hub_recommendation: Option<String>,
    ) -> Result<ChoiceCard, ChoiceError> {
        let Some(existing) = self.choices.get(id) else {
            return Err(ChoiceError::NotFound(format!(
                "choice card not found: {id}"
            )));
        };
        if existing.status != ChoiceStatus::Pending {
            return Err(ChoiceError::AlreadyResolved(format!(
                "choice card {id} is already {:?}",
                existing.status
            )));
        }

        let clean_summary = hub_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let clean_rec = hub_recommendation
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut detail_parts = Vec::new();
        if let Some(s) = clean_summary {
            detail_parts.push(s.to_owned());
        } else if let Some(p) = existing.prompt.as_deref().filter(|s| !s.trim().is_empty()) {
            detail_parts.push(p.trim().to_owned());
        }
        if let Some(r) = clean_rec {
            detail_parts.push(format!("中枢建议：{r}"));
        }
        let notice_detail = if detail_parts.is_empty() {
            existing
                .options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        } else {
            detail_parts.join("\n")
        };

        let linked_notice_id = self
            .publish_notice(NewNotice {
                level: ServiceNoticeLevel::Info,
                attention_level: AttentionLevel::L3,
                category: "choice".into(),
                title: format!("智能中枢转交决策：{}", existing.title),
                detail: notice_detail,
                agent_id: existing.agent_id.clone(),
                agent_name: existing.agent_name.clone().unwrap_or_default(),
                session_id: existing.session_id.clone(),
                deduplicate: false,
            })
            .ok()
            .map(|n| n.id);

        let card =
            self.choices
                .escalate_to_user(id, hub_summary, hub_recommendation, linked_notice_id)?;
        let _ = self.signals.send(BusSignal::Choice {
            event: "created",
            id: card.id.clone(),
            status: ChoiceStatus::Pending,
            choice: Box::new(card.clone()),
        });
        let _ = self.signals.send(BusSignal::HubGatekeeperUpdated);
        Ok(card)
    }

    pub fn publish_approval_notice(
        &self,
        approval_id: &str,
        title: &str,
        detail: &str,
        agent_id: &str,
        agent_name: &str,
        session_id: &str,
    ) {
        if let Ok(saved) = self.publish_notice(NewNotice {
            level: ServiceNoticeLevel::Warning,
            attention_level: AttentionLevel::L3,
            category: "approval".into(),
            title: title.to_owned(),
            detail: detail.to_owned(),
            agent_id: agent_id.to_owned(),
            agent_name: agent_name.to_owned(),
            session_id: session_id.to_owned(),
            deduplicate: false,
        }) {
            if let Ok(mut map) = self.approval_notices.lock() {
                if map.len() > 256 {
                    map.clear();
                }
                map.insert(approval_id.to_owned(), saved.id);
            }
        }
    }

    pub fn cancel_choice(&self, id: &str) -> Result<ChoiceCard, ChoiceError> {
        let (card, linked_notice_id) = self.choices.cancel(id)?;
        self.resolve_linked_notice(linked_notice_id);
        let _ = self.signals.send(BusSignal::Choice {
            event: "updated",
            id: card.id.clone(),
            status: card.status,
            choice: Box::new(card.clone()),
        });
        Ok(card)
    }

    /// Create a pending interactive choice card, raise an `L3` service notice across all clients,
    /// broadcast the `choice` WS frame, and await user selection/cancellation or timeout.
    pub async fn ask_choice(&self, spec: NewChoiceCard, timeout: Duration) -> (ChoiceCard, bool) {
        let notice_detail = spec
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                spec.options
                    .iter()
                    .map(|o| o.label.as_str())
                    .collect::<Vec<_>>()
                    .join(" / ")
            });

        let gatekeeper = self.attached_gatekeeper();
        let may_intercept =
            !spec.skip_hub_gatekeeper && spec.agent_id != HUB_AGENT_ID && gatekeeper.is_some();

        let (card, rx) = if may_intercept {
            let (card, rx) =
                self.choices
                    .create_pending_with_state(spec, None, GatekeeperState::HubReviewing);
            let intercepted = gatekeeper
                .as_ref()
                .is_some_and(|gk| gk.try_intercept_choice(&card, timeout.as_secs()));
            if !intercepted {
                let linked_notice_id = self
                    .publish_notice(NewNotice {
                        level: ServiceNoticeLevel::Info,
                        attention_level: AttentionLevel::L3,
                        category: "choice".into(),
                        title: format!("待你决策：{}", card.title),
                        detail: notice_detail,
                        agent_id: card.agent_id.clone(),
                        agent_name: card.agent_name.clone().unwrap_or_default(),
                        session_id: card.session_id.clone(),
                        deduplicate: false,
                    })
                    .ok()
                    .map(|n| n.id);
                let promoted = self
                    .choices
                    .promote_direct_to_user(&card.id, linked_notice_id)
                    .unwrap_or(card);
                let _ = self.signals.send(BusSignal::Choice {
                    event: "created",
                    id: promoted.id.clone(),
                    status: ChoiceStatus::Pending,
                    choice: Box::new(promoted.clone()),
                });
                (promoted, rx)
            } else {
                (card, rx)
            }
        } else {
            let linked_notice_id = self
                .publish_notice(NewNotice {
                    level: ServiceNoticeLevel::Info,
                    attention_level: AttentionLevel::L3,
                    category: "choice".into(),
                    title: format!("待你决策：{}", spec.title),
                    detail: notice_detail,
                    agent_id: spec.agent_id.clone(),
                    agent_name: spec.agent_name.clone().unwrap_or_default(),
                    session_id: spec.session_id.clone(),
                    deduplicate: false,
                })
                .ok()
                .map(|n| n.id);

            let (card, rx) = self.choices.create_pending(spec, linked_notice_id);
            let _ = self.signals.send(BusSignal::Choice {
                event: "created",
                id: card.id.clone(),
                status: ChoiceStatus::Pending,
                choice: Box::new(card.clone()),
            });
            (card, rx)
        };
        let card_id = card.id.clone();

        // Guard ensures dropping the future (e.g. session stop/abort) never leaves a zombie card.
        let mut guard = PendingChoiceGuard {
            bus: self.clone(),
            choice_id: card_id.clone(),
            armed: true,
        };

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(resolved)) => {
                guard.armed = false;
                (resolved, false)
            }
            Ok(Err(_)) => {
                guard.armed = false;
                let fallback = self.cancel_pending_internal(&card_id).unwrap_or(card);
                (fallback, false)
            }
            Err(_) => {
                guard.armed = false;
                let timed_out_card = self.cancel_pending_internal(&card_id).unwrap_or(card);
                (timed_out_card, true)
            }
        }
    }

    fn cancel_pending_internal(&self, id: &str) -> Option<ChoiceCard> {
        let (card, linked_notice_id) = self.choices.cancel_if_pending(id)?;
        self.resolve_linked_notice(linked_notice_id);
        let _ = self.signals.send(BusSignal::Choice {
            event: "updated",
            id: card.id.clone(),
            status: card.status,
            choice: Box::new(card.clone()),
        });
        Some(card)
    }

    fn resolve_linked_notice(&self, linked_notice_id: Option<String>) {
        if let Some(notice_id) = linked_notice_id {
            let _ = self.mark_notices_read(&[notice_id], false);
        }
    }

    /// Build the `astmora-core` `ToolProvider` that exposes `ask_choice` and `notify_user`
    /// to agents without modifying kernel source code.
    pub fn tool_provider(&self) -> Arc<dyn ToolProvider> {
        Arc::new(WorkbenchToolProvider { bus: self.clone() })
    }

    /// Spawn a lightweight background observer that automatically translates critical
    /// `astmora-core` `RuntimeEvent` broadcasts into persistent `L1`–`L3` service notices.
    pub fn spawn_runtime_observer(&self, runtime: &Runtime) -> tokio::task::JoinHandle<()> {
        let bus = self.clone();
        let rt = runtime.clone();
        let mut rx = runtime.subscribe_events();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(BroadcastEvent { agent_id, event }) => {
                        bus.handle_runtime_event(&rt, &agent_id, &event);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    fn handle_runtime_event(&self, runtime: &Runtime, agent_id: &str, event: &RuntimeEvent) {
        let agent_name = if agent_id.is_empty() {
            String::new()
        } else {
            runtime
                .agents()
                .get(agent_id)
                .map(|a| a.name)
                .unwrap_or_else(|_| agent_id.to_owned())
        };

        let gatekeeper = self.attached_gatekeeper();
        let digest_incident =
            |category: &str, title: &str, detail: &str, target_aid: &str, target_sid: &str| {
                if target_aid == HUB_AGENT_ID {
                    return false;
                }
                gatekeeper.as_ref().is_some_and(|gk| {
                    gk.on_system_incident(target_aid, target_sid, category, title, detail)
                })
            };

        let maybe_notice = match event {
            RuntimeEvent::Error {
                session_id,
                message,
            } => {
                // Intentional user cancellations should not trigger error alerts.
                if message.to_ascii_lowercase().contains("cancel") {
                    None
                } else {
                    let title = format!("{agent_name} 执行出错");
                    let silenced =
                        digest_incident("runtime", &title, message, agent_id, session_id);
                    Some(NewNotice {
                        level: ServiceNoticeLevel::Error,
                        attention_level: if silenced {
                            AttentionLevel::L0
                        } else {
                            AttentionLevel::L3
                        },
                        category: "runtime".into(),
                        title,
                        detail: message.clone(),
                        agent_id: agent_id.to_owned(),
                        agent_name,
                        session_id: session_id.clone(),
                        deduplicate: true,
                    })
                }
            }
            RuntimeEvent::CompactCompleted {
                target_agent_id,
                target_session_id,
                ok: false,
                ..
            } => {
                let target_name = runtime
                    .agents()
                    .get(target_agent_id)
                    .map(|a| a.name)
                    .unwrap_or_else(|_| target_agent_id.clone());
                let title = format!("{target_name} 后台上下文整理失败");
                let detail = format!(
                    "窗口 {target_session_id} 的异步整理任务未成功应用，将保留当前上下文继续运行。"
                );
                let silenced = digest_incident(
                    "compact",
                    &title,
                    &detail,
                    target_agent_id,
                    target_session_id,
                );
                Some(NewNotice {
                    level: ServiceNoticeLevel::Warning,
                    attention_level: if silenced {
                        AttentionLevel::L0
                    } else {
                        AttentionLevel::L2
                    },
                    category: "compact".into(),
                    title,
                    detail,
                    agent_id: target_agent_id.clone(),
                    agent_name: target_name,
                    session_id: target_session_id.clone(),
                    deduplicate: true,
                })
            }
            RuntimeEvent::CompactCooldown {
                target_agent_id,
                target_session_id,
                consecutive_failures,
                cooldown_until,
                last_error,
            } => {
                let target_name = runtime
                    .agents()
                    .get(target_agent_id)
                    .map(|a| a.name)
                    .unwrap_or_else(|_| target_agent_id.clone());
                let title = format!("{target_name} 会话已进入压缩熔断冷却，建议人工切换会话");
                let detail = format!(
                    "窗口 {target_session_id} 连续 {consecutive_failures} 次上下文整理失败，已暂停自动整理直到 {cooldown_until}。该会话体积可能超出自动整理能力，建议人工切换新会话继续业务（旧会话可退役），失败详情：{last_error}"
                );
                let silenced = digest_incident(
                    "compact",
                    &title,
                    &detail,
                    target_agent_id,
                    target_session_id,
                );
                Some(NewNotice {
                    level: ServiceNoticeLevel::Warning,
                    attention_level: if silenced {
                        AttentionLevel::L0
                    } else {
                        AttentionLevel::L2
                    },
                    category: "compact".into(),
                    title,
                    detail,
                    agent_id: target_agent_id.clone(),
                    agent_name: target_name,
                    session_id: target_session_id.clone(),
                    deduplicate: true,
                })
            }
            RuntimeEvent::SoulTakeoverRecovered {
                slot,
                rolled_back,
                intent,
                ..
            } => Some(NewNotice {
                level: if *rolled_back {
                    ServiceNoticeLevel::Warning
                } else {
                    ServiceNoticeLevel::Info
                },
                attention_level: if *rolled_back {
                    AttentionLevel::L2
                } else {
                    AttentionLevel::L1
                },
                category: "system".into(),
                title: if *rolled_back {
                    format!("热更新已自动回滚至 {slot}")
                } else {
                    format!("热更新接管完成（槽位 {slot}）")
                },
                detail: intent.clone(),
                agent_id: agent_id.to_owned(),
                agent_name,
                session_id: String::new(),
                deduplicate: false,
            }),
            RuntimeEvent::HubDelegationFinished {
                target_agent_id,
                session_id,
                ok: false,
                deliverable,
                ..
            } => {
                let target_name = runtime
                    .agents()
                    .get(target_agent_id)
                    .map(|a| a.name)
                    .unwrap_or_else(|_| target_agent_id.clone());
                let title = format!("委派给 {target_name} 的任务失败");
                let detail: String = deliverable.chars().take(240).collect();
                let silenced =
                    digest_incident("delegation", &title, &detail, target_agent_id, session_id);
                Some(NewNotice {
                    level: ServiceNoticeLevel::Warning,
                    attention_level: if silenced {
                        AttentionLevel::L0
                    } else {
                        AttentionLevel::L2
                    },
                    category: "delegation".into(),
                    title,
                    detail,
                    agent_id: target_agent_id.clone(),
                    agent_name: target_name,
                    session_id: session_id.clone(),
                    deduplicate: true,
                })
            }
            RuntimeEvent::ApprovalRequired {
                session_id,
                approval_id,
                tool_name,
                risk,
                reason,
                summary,
                approval_key,
                title,
                category,
                source,
                ..
            } => {
                if gatekeeper.as_ref().is_some_and(|gk| {
                    gk.should_intercept_approval(
                        agent_id,
                        *risk,
                        Some(approval_key.as_str()),
                        category.as_deref(),
                        source.as_deref(),
                    )
                }) {
                    None
                } else {
                    let notice_title = title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("待你审批：{tool_name}"));
                    let detail = if !summary.trim().is_empty() {
                        summary.clone()
                    } else {
                        reason.clone()
                    };
                    self.publish_approval_notice(
                        approval_id,
                        &notice_title,
                        &detail,
                        agent_id,
                        &agent_name,
                        session_id,
                    );
                    None
                }
            }
            RuntimeEvent::ApprovalResolved { approval_id, .. } => {
                let linked_id = self
                    .approval_notices
                    .lock()
                    .ok()
                    .and_then(|mut map| map.remove(approval_id));
                self.resolve_linked_notice(linked_id);
                None
            }
            RuntimeEvent::CredentialRequired {
                session_id,
                request_id,
                name,
                credential_id,
                reason,
                ..
            } => {
                let display = if !name.trim().is_empty() {
                    name.trim()
                } else {
                    credential_id.trim()
                };
                if let Ok(saved) = self.publish_notice(NewNotice {
                    level: ServiceNoticeLevel::Info,
                    attention_level: AttentionLevel::L3,
                    category: "credential".into(),
                    title: format!("待填凭证：{display}"),
                    detail: reason.clone(),
                    agent_id: agent_id.to_owned(),
                    agent_name,
                    session_id: session_id.clone(),
                    deduplicate: false,
                }) {
                    if let Ok(mut map) = self.credential_notices.lock() {
                        if map.len() > 256 {
                            map.clear();
                        }
                        map.insert(request_id.clone(), saved.id);
                    }
                }
                None
            }
            RuntimeEvent::CredentialResolved { request_id, .. } => {
                let linked_id = self
                    .credential_notices
                    .lock()
                    .ok()
                    .and_then(|mut map| map.remove(request_id));
                self.resolve_linked_notice(linked_id);
                None
            }
            RuntimeEvent::SecurityBlocked {
                session_id,
                tool_name,
                risk,
                reason,
                ..
            } => {
                let title = format!("{agent_name} 触发安全策略拦截 ({tool_name} · {risk})");
                let silenced = digest_incident("security", &title, reason, agent_id, session_id);
                Some(NewNotice {
                    level: ServiceNoticeLevel::Warning,
                    attention_level: if silenced {
                        AttentionLevel::L0
                    } else {
                        AttentionLevel::L2
                    },
                    category: "security".into(),
                    title,
                    detail: reason.clone(),
                    agent_id: agent_id.to_owned(),
                    agent_name,
                    session_id: session_id.clone(),
                    deduplicate: true,
                })
            }
            RuntimeEvent::ScheduleFired {
                session_id,
                content,
                triggered_turn: true,
                ..
            } => Some(NewNotice {
                level: ServiceNoticeLevel::Info,
                attention_level: AttentionLevel::L1,
                category: "schedule".into(),
                title: format!("{agent_name} 定时唤醒已触发"),
                detail: content.chars().take(240).collect(),
                agent_id: agent_id.to_owned(),
                agent_name,
                session_id: session_id.clone(),
                deduplicate: false,
            }),
            _ => None,
        };

        if let Some(notice) = maybe_notice {
            if let Err(err) = self.publish_notice(notice) {
                tracing::warn!(%err, "failed to record runtime event into service_notices");
            }
        }
    }
}

struct PendingChoiceGuard {
    bus: AttentionBus,
    choice_id: String,
    armed: bool,
}

impl Drop for PendingChoiceGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.bus.cancel_pending_internal(&self.choice_id);
        }
    }
}

/// First-party workbench `ToolProvider` injected into `astmora-core` via
/// `Runtime::register_tool_provider`.
struct WorkbenchToolProvider {
    bus: AttentionBus,
}

#[async_trait]
impl ToolProvider for WorkbenchToolProvider {
    fn id(&self) -> &str {
        "astmora-workbench-bus"
    }

    fn tools_for_session(&self, agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        if agent.persona.eq_ignore_ascii_case("project_owner") {
            return Vec::new();
        }
        match kind {
            SessionKind::Main | SessionKind::Fork => {
                vec![ask_choice_tool_def(), notify_user_tool_def(), call_user_tool_def()]
            }
            SessionKind::Background => vec![notify_user_tool_def(), call_user_tool_def()],
            SessionKind::Compact | SessionKind::Review => Vec::new(),
        }
    }

    fn hub_tool_scope(&self, name: &str) -> Option<astmora_core::runtime::HubToolScope> {
        use astmora_core::runtime::HubToolScope;
        match name {
            "ask_choice" => Some(HubToolScope::MAIN_DECISION | HubToolScope::FORK_GENERAL),
            "notify_user" | "call_user" => Some(HubToolScope::FORK_GENERAL),
            _ => None,
        }
    }

    fn tool_activation_policy(
        &self,
        name: &str,
        agent: &AgentConfig,
        _session: &astmora_core::domain::HotSession,
    ) -> Option<astmora_core::runtime::ToolActivationPolicy> {
        use astmora_core::runtime::ToolActivationPolicy;
        match name {
            "ask_choice" | "notify_user" => {
                if agent.is_hub {
                    Some(ToolActivationPolicy::Resident)
                } else {
                    Some(ToolActivationPolicy::DeferredGroup {
                        group: "orchestration",
                        network_gated: false,
                    })
                }
            }
            "call_user" => Some(ToolActivationPolicy::Resident),
            _ => None,
        }
    }

    fn classify_safety(&self, _name: &str, _arguments: &Value) -> ToolSafetyClass {
        ToolSafetyClass::ExclusiveSerial
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        match name {
            "ask_choice" => Some(self.exec_ask_choice(ctx, arguments).await),
            "notify_user" => Some(self.exec_notify_user(ctx, arguments)),
            "call_user" => Some(self.exec_call_user(ctx, arguments)),
            _ => None,
        }
    }
}

impl WorkbenchToolProvider {
    async fn exec_ask_choice(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(title) = title else {
            return ToolExecutionOutput::err("ask_choice requires a non-empty `title`");
        };

        let raw_options = args.get("options").and_then(Value::as_array);
        let Some(raw_options) = raw_options else {
            return ToolExecutionOutput::err("ask_choice requires an `options` array");
        };

        let mut options = Vec::with_capacity(raw_options.len());
        for (idx, item) in raw_options.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let label = obj
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(label) = label else {
                continue;
            };
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("opt_{}", idx + 1));
            if options.iter().any(|o: &ChoiceOption| o.id == id) {
                continue;
            }
            let desc = obj
                .get("desc")
                .or_else(|| obj.get("description"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let recommended = obj.get("recommended").and_then(Value::as_bool);
            options.push(ChoiceOption {
                id,
                label: label.to_owned(),
                desc,
                recommended,
            });
        }
        if options.is_empty() {
            return ToolExecutionOutput::err(
                "ask_choice requires at least one valid option with a non-empty `label`",
            );
        }

        let prompt = args
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let mode = args
            .get("mode")
            .and_then(Value::as_str)
            .map(ChoiceMode::parse)
            .unwrap_or(ChoiceMode::Single);
        let allow_custom = args
            .get("allow_custom")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let delivery = args
            .get("delivery")
            .and_then(Value::as_str)
            .map(ChoiceDelivery::parse)
            .unwrap_or(ChoiceDelivery::Auto);
        let timeout_secs = args
            .get("timeout_sec")
            .or_else(|| args.get("timeout_secs"))
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_CHOICE_TIMEOUT_SECS)
            .clamp(MIN_CHOICE_TIMEOUT_SECS, MAX_CHOICE_TIMEOUT_SECS);

        let (resolved, timed_out) = self
            .bus
            .ask_choice(
                NewChoiceCard {
                    agent_id: ctx.agent.id.clone(),
                    agent_name: Some(ctx.agent.name.clone()),
                    session_id: ctx.session_id.clone(),
                    title: title.to_owned(),
                    prompt,
                    mode,
                    options,
                    allow_custom,
                    delivery,
                    skip_hub_gatekeeper: false,
                },
                Duration::from_secs(timeout_secs),
            )
            .await;

        ToolExecutionOutput::ok_json(json!({
            "ok": resolved.status == ChoiceStatus::Answered,
            "choice_id": resolved.id,
            "status": resolved.status,
            "timed_out": timed_out,
            "selected_ids": resolved.selected_ids.unwrap_or_default(),
            "selected_labels": resolved.selected_labels.unwrap_or_default(),
            "custom_text": resolved.custom_text,
            "resolved_by": resolved.resolved_by,
        }))
    }

    fn exec_notify_user(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(title) = title else {
            return ToolExecutionOutput::err("notify_user requires a non-empty `title`");
        };
        let detail = args
            .get("detail")
            .or_else(|| args.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let attention_level = args
            .get("attention_level")
            .and_then(Value::as_str)
            .and_then(AttentionLevel::parse)
            .unwrap_or(AttentionLevel::L1);
        let level = args
            .get("level")
            .and_then(Value::as_str)
            .and_then(ServiceNoticeLevel::parse)
            .unwrap_or_else(|| attention_level.default_notice_level());
        let category = args
            .get("category")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("agent")
            .to_owned();
        let deduplicate = args
            .get("deduplicate")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        match self.bus.publish_notice(NewNotice {
            level,
            attention_level,
            category,
            title: title.to_owned(),
            detail,
            agent_id: ctx.agent.id.clone(),
            agent_name: ctx.agent.name.clone(),
            session_id: ctx.session_id.clone(),
            deduplicate,
        }) {
            Ok(notice) => ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "notice": notice,
            })),
            Err(err) => ToolExecutionOutput::err(format!("failed to publish notice: {err}")),
        }
    }

    fn exec_call_user(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let reason = args
            .get("reason")
            .or_else(|| args.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(reason) = reason else {
            return ToolExecutionOutput::err("call_user requires a non-empty `reason`");
        };
        let opening_line = args
            .get("opening_line")
            .or_else(|| args.get("message"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("你好，我是{}，刚有件事想电话跟你说一下：{}", ctx.agent.name, reason));
        let urgency = args
            .get("urgency")
            .and_then(Value::as_str)
            .map(VoiceCallUrgency::parse)
            .unwrap_or(VoiceCallUrgency::Normal);
        let timeout_secs = args
            .get("timeout_secs")
            .or_else(|| args.get("timeout_sec"))
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_CALL_TIMEOUT_SECS)
            .clamp(MIN_CALL_TIMEOUT_SECS, MAX_CALL_TIMEOUT_SECS);
        let session_id = args
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| "main".to_owned());

        let call = self.bus.initiate_voice_call(NewVoiceCall {
            kind: VoiceCallKind::Hub,
            agent_id: ctx.agent.id.clone(),
            agent_name: ctx.agent.name.clone(),
            session_id,
            reason: reason.to_owned(),
            opening_line,
            urgency,
            timeout_secs,
            group_id: None,
            group_name: None,
            room_id: None,
            participant_count: None,
        });
        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "call": call,
            "hint": "已向用户的在线设备（Android 手机等）发出实时语音来电振铃，接听后会自动播报 opening_line 并进入双向语音通话。",
        }))
    }
}

fn ask_choice_tool_def() -> ToolDefinition {
    ToolDefinition {
        name: "ask_choice".into(),
        description: "向用户展示交互式选择卡片（单选/多选/可补充自定义文本），并通过 L3 注意力通知提醒用户决策。调用后会等待用户确认或取消并返回结构化选择结果。适用于方案拍板、高风险确认、多路径分歧等需要人类决策的场景。".into(),
        parameters: json!({
            "type": "object",
            "required": ["title", "options"],
            "properties": {
                "title": {
                    "type": "string",
                    "description": "卡片标题（简短明确，如“选择数据库迁移方案”）"
                },
                "prompt": {
                    "type": "string",
                    "description": "补充说明或上下文背景"
                },
                "mode": {
                    "type": "string",
                    "enum": ["single", "multi"],
                    "description": "single（默认单选）或 multi（多选）"
                },
                "options": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "required": ["id", "label"],
                        "properties": {
                            "id": { "type": "string" },
                            "label": { "type": "string" },
                            "desc": { "type": "string" },
                            "recommended": { "type": "boolean" }
                        }
                    }
                },
                "allow_custom": {
                    "type": "boolean",
                    "description": "是否允许用户输入自定义补充说明（默认 true）"
                },
                "delivery": {
                    "type": "string",
                    "enum": ["auto", "chat", "overlay"],
                    "description": "展示方式：auto / chat / overlay（默认 auto）"
                },
                "timeout_sec": {
                    "type": "integer",
                    "description": "等待用户响应的超时秒数（默认 300）"
                }
            }
        }),
    }
}

fn notify_user_tool_def() -> ToolDefinition {
    ToolDefinition {
        name: "notify_user".into(),
        description: "向用户工作台注意力总线发布 L0-L3 分级通知（非阻塞）：L0 静默审计、L1 常规播报、L2 需关注预警、L3 强提醒告警。".into(),
        parameters: json!({
            "type": "object",
            "required": ["title"],
            "properties": {
                "title": {
                    "type": "string",
                    "description": "通知标题"
                },
                "detail": {
                    "type": "string",
                    "description": "详细内容"
                },
                "attention_level": {
                    "type": "string",
                    "enum": ["L0", "L1", "L2", "L3"],
                    "description": "注意力等级：L0 静默审计、L1 常规信息、L2 重要提醒、L3 紧急告警（默认 L1）"
                },
                "level": {
                    "type": "string",
                    "enum": ["info", "warning", "error"],
                    "description": "通知严重度，默认根据 attention_level 自动推导"
                },
                "category": {
                    "type": "string",
                    "description": "业务分类（如 agent / system / deploy / patrol）"
                },
                "deduplicate": {
                    "type": "boolean",
                    "description": "是否对同标题未读通知去重累加计数（默认 false）"
                }
            }
        }),
    }
}

fn call_user_tool_def() -> ToolDefinition {
    ToolDefinition {
        name: "call_user".into(),
        description: "主动向主人发起实时语音来电（让 Android 手机等客户端响铃并弹出全屏来电界面；接听后自动朗读 opening_line 开场白并进入全双工实时语音对话）。适用于用户明确要求“打电话叫我/来电提醒”，或遇重大故障、任务完成需立即口头汇报、紧急拍板等高优先级场景。".into(),
        parameters: json!({
            "type": "object",
            "required": ["reason", "opening_line"],
            "properties": {
                "reason": {
                    "type": "string",
                    "description": "来电事由短标题（显示在手机来电界面，如“部署完成汇报”或“线上告警需确认”）"
                },
                "opening_line": {
                    "type": "string",
                    "description": "主人接听电话后第一句自动开口说的话（自然简短口语，不要带 Markdown 符号）"
                },
                "urgency": {
                    "type": "string",
                    "enum": ["normal", "urgent"],
                    "description": "紧急程度：normal（常规来电）/ urgent（紧急强响铃来电）"
                },
                "session_id": {
                    "type": "string",
                    "description": "通话同步的会话 ID（默认 main）"
                },
                "timeout_secs": {
                    "type": "integer",
                    "description": "振铃超时秒数（15~180，默认 60）"
                }
            }
        }),
    }
}

#[cfg(test)]
mod pet_proactive_tests {
    use super::*;

    #[test]
    fn emit_pet_proactive_does_not_create_voice_call() {
        let bus = AttentionBus::in_memory().expect("bus");
        let mut rx = bus.subscribe();
        let cue = bus.emit_pet_proactive(NewPetProactiveCue {
            agent_id: HUB_AGENT_ID.to_owned(),
            agent_name: "傻妞".to_owned(),
            session_id: "main".to_owned(),
            reason: "主动对话 (idle_checkin)".to_owned(),
            opening_line: "下午好，看你在琢磨 Paseo 呢。".to_owned(),
            urgency: VoiceCallUrgency::Normal,
        });
        assert!(cue.id.starts_with("pet-proactive-"));
        assert!(
            bus.voice_calls().list_active().is_empty(),
            "pet proactive cue must not register an active VoiceCall"
        );
        match rx.try_recv().expect("expected PetProactive signal") {
            BusSignal::PetProactive { cue: got } => {
                assert_eq!(got.id, cue.id);
                assert_eq!(got.opening_line, "下午好，看你在琢磨 Paseo 呢。");
            }
            other => panic!("expected BusSignal::PetProactive, got {other:?}"),
        }
        assert!(
            rx.try_recv().is_err(),
            "emit_pet_proactive must not emit any secondary VoiceCall signal"
        );
    }
}
