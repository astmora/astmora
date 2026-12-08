use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use uuid::Uuid;

const MAX_RETAINED_CARDS: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChoiceOption {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceMode {
    Single,
    Multi,
}

impl ChoiceMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "multi" | "multiple" => Self::Multi,
            _ => Self::Single,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceDelivery {
    Auto,
    Chat,
    Overlay,
}

impl ChoiceDelivery {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "chat" => Self::Chat,
            "overlay" => Self::Overlay,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceStatus {
    Pending,
    Answered,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatekeeperState {
    #[default]
    DirectToUser,
    HubReviewing,
    HubResolved,
    EscalatedToUser,
}

/// Wire-compatible Choice Card matching `clients/app/src/api.ts` (`ChoiceCard`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChoiceCard {
    pub id: String,
    pub agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    pub session_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub mode: ChoiceMode,
    pub options: Vec<ChoiceOption>,
    pub allow_custom: bool,
    pub delivery: ChoiceDelivery,
    pub status: ChoiceStatus,
    #[serde(default)]
    pub gatekeeper_state: GatekeeperState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_recommendation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_labels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_text: Option<String>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChoiceListResponse {
    pub items: Vec<ChoiceCard>,
    pub pending_count: usize,
}

#[derive(Clone, Debug)]
pub struct NewChoiceCard {
    pub agent_id: String,
    pub agent_name: Option<String>,
    pub session_id: String,
    pub title: String,
    pub prompt: Option<String>,
    pub mode: ChoiceMode,
    pub options: Vec<ChoiceOption>,
    pub allow_custom: bool,
    pub delivery: ChoiceDelivery,
    pub skip_hub_gatekeeper: bool,
}

#[derive(Clone, Debug)]
pub enum ChoiceError {
    NotFound(String),
    AlreadyResolved(String),
    InvalidInput(String),
}

impl std::fmt::Display for ChoiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(msg) | Self::AlreadyResolved(msg) | Self::InvalidInput(msg) => {
                f.write_str(msg)
            }
        }
    }
}

impl std::error::Error for ChoiceError {}

#[derive(Default)]
struct ChoiceBrokerInner {
    cards: Vec<ChoiceCard>,
    waiters: HashMap<String, oneshot::Sender<ChoiceCard>>,
    notice_links: HashMap<String, String>,
}

#[derive(Clone, Default)]
pub struct ChoiceBroker {
    inner: Arc<Mutex<ChoiceBrokerInner>>,
}

impl ChoiceBroker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_pending(
        &self,
        spec: NewChoiceCard,
        linked_notice_id: Option<String>,
    ) -> (ChoiceCard, oneshot::Receiver<ChoiceCard>) {
        self.create_pending_with_state(spec, linked_notice_id, GatekeeperState::DirectToUser)
    }

    pub fn create_pending_with_state(
        &self,
        spec: NewChoiceCard,
        linked_notice_id: Option<String>,
        gatekeeper_state: GatekeeperState,
    ) -> (ChoiceCard, oneshot::Receiver<ChoiceCard>) {
        let id = format!("choice_{}", Uuid::new_v4().simple());
        let card = ChoiceCard {
            id: id.clone(),
            agent_id: spec.agent_id,
            agent_name: spec.agent_name.filter(|s| !s.trim().is_empty()),
            session_id: spec.session_id,
            title: spec.title,
            prompt: spec.prompt.filter(|s| !s.trim().is_empty()),
            mode: spec.mode,
            options: spec.options,
            allow_custom: spec.allow_custom,
            delivery: spec.delivery,
            status: ChoiceStatus::Pending,
            gatekeeper_state,
            hub_summary: None,
            hub_recommendation: None,
            resolved_by: None,
            selected_ids: None,
            selected_labels: None,
            custom_text: None,
            created_at: Utc::now().to_rfc3339(),
            answered_at: None,
        };
        let (tx, rx) = oneshot::channel();
        let mut guard = self.inner.lock().expect("choice broker mutex poisoned");
        guard.cards.push(card.clone());
        guard.waiters.insert(id.clone(), tx);
        if let Some(notice_id) = linked_notice_id {
            guard.notice_links.insert(id, notice_id);
        }
        prune_old_resolved(&mut guard);
        (card, rx)
    }

    pub fn get(&self, id: &str) -> Option<ChoiceCard> {
        let guard = self.inner.lock().expect("choice broker mutex poisoned");
        guard.cards.iter().find(|c| c.id == id).cloned()
    }

    pub fn list(
        &self,
        agent: Option<&str>,
        session: Option<&str>,
        pending_only: bool,
    ) -> ChoiceListResponse {
        self.list_with_options(agent, session, pending_only, false)
    }

    pub fn list_with_options(
        &self,
        agent: Option<&str>,
        session: Option<&str>,
        pending_only: bool,
        include_hub_reviewing: bool,
    ) -> ChoiceListResponse {
        let guard = self.inner.lock().expect("choice broker mutex poisoned");
        let agent_filter = agent.map(str::trim).filter(|s| !s.is_empty());
        let session_filter = session.map(str::trim).filter(|s| !s.is_empty());

        let mut items: Vec<ChoiceCard> = guard
            .cards
            .iter()
            .filter(|card| {
                if !include_hub_reviewing
                    && card.status == ChoiceStatus::Pending
                    && card.gatekeeper_state == GatekeeperState::HubReviewing
                {
                    return false;
                }
                if let Some(a) = agent_filter {
                    if card.agent_id != a {
                        return false;
                    }
                }
                if let Some(s) = session_filter {
                    if card.session_id != s {
                        return false;
                    }
                }
                if pending_only && card.status != ChoiceStatus::Pending {
                    return false;
                }
                true
            })
            .cloned()
            .collect();

        // Pending cards first, newest first within each group.
        items.sort_by(|a, b| {
            let a_pending = a.status == ChoiceStatus::Pending;
            let b_pending = b.status == ChoiceStatus::Pending;
            b_pending
                .cmp(&a_pending)
                .then_with(|| b.created_at.cmp(&a.created_at))
        });

        let pending_count = guard
            .cards
            .iter()
            .filter(|card| {
                if card.status != ChoiceStatus::Pending {
                    return false;
                }
                if !include_hub_reviewing && card.gatekeeper_state == GatekeeperState::HubReviewing
                {
                    return false;
                }
                if let Some(a) = agent_filter {
                    if card.agent_id != a {
                        return false;
                    }
                }
                if let Some(s) = session_filter {
                    if card.session_id != s {
                        return false;
                    }
                }
                true
            })
            .count();

        ChoiceListResponse {
            items,
            pending_count,
        }
    }

    pub fn answer(
        &self,
        id: &str,
        selected_ids: Vec<String>,
        custom_text: Option<String>,
    ) -> Result<(ChoiceCard, Option<String>), ChoiceError> {
        self.answer_by(id, selected_ids, custom_text, "user")
    }

    pub fn answer_by(
        &self,
        id: &str,
        selected_ids: Vec<String>,
        custom_text: Option<String>,
        resolved_by: &str,
    ) -> Result<(ChoiceCard, Option<String>), ChoiceError> {
        let mut guard = self.inner.lock().expect("choice broker mutex poisoned");
        let Some(card) = guard.cards.iter_mut().find(|c| c.id == id) else {
            return Err(ChoiceError::NotFound(format!(
                "choice card not found: {id}"
            )));
        };
        if card.status != ChoiceStatus::Pending {
            return Err(ChoiceError::AlreadyResolved(format!(
                "choice card {id} is already {:?}",
                card.status
            )));
        }

        let mut deduped_ids = Vec::new();
        let mut selected_labels = Vec::new();
        for raw_id in selected_ids {
            let opt_id = raw_id.trim();
            if opt_id.is_empty() || deduped_ids.iter().any(|existing| existing == opt_id) {
                continue;
            }
            let Some(opt) = card.options.iter().find(|o| o.id == opt_id) else {
                return Err(ChoiceError::InvalidInput(format!(
                    "unknown option id `{opt_id}` for choice card {id}"
                )));
            };
            deduped_ids.push(opt.id.clone());
            selected_labels.push(opt.label.clone());
        }

        if card.mode == ChoiceMode::Single && deduped_ids.len() > 1 {
            return Err(ChoiceError::InvalidInput(
                "single-select choice card accepts at most one option".into(),
            ));
        }

        let cleaned_custom = custom_text
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if cleaned_custom.is_some() && !card.allow_custom {
            return Err(ChoiceError::InvalidInput(
                "custom text is not allowed for this choice card".into(),
            ));
        }
        if deduped_ids.is_empty() && cleaned_custom.is_none() {
            return Err(ChoiceError::InvalidInput(
                "please select at least one option or enter custom text".into(),
            ));
        }

        card.status = ChoiceStatus::Answered;
        card.resolved_by = Some(resolved_by.to_owned());
        if resolved_by == crate::domain::HUB_AGENT_ID {
            card.gatekeeper_state = GatekeeperState::HubResolved;
        }
        card.selected_ids = Some(deduped_ids);
        card.selected_labels = Some(selected_labels);
        card.custom_text = cleaned_custom;
        card.answered_at = Some(Utc::now().to_rfc3339());
        let updated = card.clone();

        if let Some(waiter) = guard.waiters.remove(id) {
            let _ = waiter.send(updated.clone());
        }
        let notice_id = guard.notice_links.remove(id);
        Ok((updated, notice_id))
    }

    pub fn promote_direct_to_user(
        &self,
        id: &str,
        linked_notice_id: Option<String>,
    ) -> Result<ChoiceCard, ChoiceError> {
        let mut guard = self.inner.lock().expect("choice broker mutex poisoned");
        let Some(card) = guard.cards.iter_mut().find(|c| c.id == id) else {
            return Err(ChoiceError::NotFound(format!(
                "choice card not found: {id}"
            )));
        };
        if card.status != ChoiceStatus::Pending {
            return Err(ChoiceError::AlreadyResolved(format!(
                "choice card {id} is already {:?}",
                card.status
            )));
        }
        card.gatekeeper_state = GatekeeperState::DirectToUser;
        let updated = card.clone();
        if let Some(notice_id) = linked_notice_id {
            guard.notice_links.insert(id.to_owned(), notice_id);
        }
        Ok(updated)
    }

    pub fn escalate_to_user(
        &self,
        id: &str,
        hub_summary: Option<String>,
        hub_recommendation: Option<String>,
        linked_notice_id: Option<String>,
    ) -> Result<ChoiceCard, ChoiceError> {
        let mut guard = self.inner.lock().expect("choice broker mutex poisoned");
        let Some(card) = guard.cards.iter_mut().find(|c| c.id == id) else {
            return Err(ChoiceError::NotFound(format!(
                "choice card not found: {id}"
            )));
        };
        if card.status != ChoiceStatus::Pending {
            return Err(ChoiceError::AlreadyResolved(format!(
                "choice card {id} is already {:?}",
                card.status
            )));
        }
        card.gatekeeper_state = GatekeeperState::EscalatedToUser;
        card.hub_summary = hub_summary
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        card.hub_recommendation = hub_recommendation
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let updated = card.clone();
        if let Some(notice_id) = linked_notice_id {
            guard.notice_links.insert(id.to_owned(), notice_id);
        }
        Ok(updated)
    }

    pub fn cancel(&self, id: &str) -> Result<(ChoiceCard, Option<String>), ChoiceError> {
        let mut guard = self.inner.lock().expect("choice broker mutex poisoned");
        let Some(card) = guard.cards.iter_mut().find(|c| c.id == id) else {
            return Err(ChoiceError::NotFound(format!(
                "choice card not found: {id}"
            )));
        };
        if card.status != ChoiceStatus::Pending {
            return Err(ChoiceError::AlreadyResolved(format!(
                "choice card {id} is already {:?}",
                card.status
            )));
        }
        card.status = ChoiceStatus::Cancelled;
        card.answered_at = Some(Utc::now().to_rfc3339());
        let updated = card.clone();

        if let Some(waiter) = guard.waiters.remove(id) {
            let _ = waiter.send(updated.clone());
        }
        let notice_id = guard.notice_links.remove(id);
        Ok((updated, notice_id))
    }

    /// Best-effort cancellation used on `ask_choice` timeout or future cancellation.
    /// Returns `Some((card, linked_notice_id))` only if the card was still pending.
    pub fn cancel_if_pending(&self, id: &str) -> Option<(ChoiceCard, Option<String>)> {
        let mut guard = self.inner.lock().expect("choice broker mutex poisoned");
        let card = guard.cards.iter_mut().find(|c| c.id == id)?;
        if card.status != ChoiceStatus::Pending {
            return None;
        }
        card.status = ChoiceStatus::Cancelled;
        card.answered_at = Some(Utc::now().to_rfc3339());
        let updated = card.clone();
        guard.waiters.remove(id);
        let notice_id = guard.notice_links.remove(id);
        Some((updated, notice_id))
    }
}

fn prune_old_resolved(inner: &mut ChoiceBrokerInner) {
    if inner.cards.len() <= MAX_RETAINED_CARDS {
        return;
    }
    let overflow = inner.cards.len() - MAX_RETAINED_CARDS;
    let mut dropped = 0usize;
    inner.cards.retain(|card| {
        if dropped < overflow && card.status != ChoiceStatus::Pending {
            dropped += 1;
            false
        } else {
            true
        }
    });
}
