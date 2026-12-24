use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::domain::{
    AgentConfig, AttentionItem, AttentionMutation, BoardDag, CreateDagNodeSpec, CreateDagRequest,
    DagNodeMutation, DagNodeStatus, DagStatus, DomainError, HotSession, Schedule, SessionKind,
    WindowAttention, MAIN_SESSION_ID,
};

use super::{
    engine::Runtime, events::RuntimeEvent, fork::ForkRunStatus, tools::ToolExecutionOutput,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardContextMode {
    #[default]
    Auto,
    HubOnly,
    Off,
}

impl BoardContextMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "0" | "disabled" => Self::Off,
            "hub_only" | "hub" | "hub-only" => Self::HubOnly,
            _ => Self::Auto,
        }
    }

    pub fn from_env() -> Self {
        std::env::var("ASTMORA_BOARD_CONTEXT_MODE")
            .ok()
            .map(|v| Self::parse(&v))
            .unwrap_or(Self::Auto)
    }
}

/// Live Attention view for a single window `(agent_id, session_id)`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowAttentionView {
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    /// `"main"` | `"fork"` | `"background"`
    pub session_kind: String,
    pub running: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_focus: Option<AttentionItem>,
    /// LIFO stack of suspended items waiting to be popped and finished.
    #[serde(default)]
    pub deferred_stack: Vec<AttentionItem>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardCounts {
    pub busy_windows: usize,
    pub suspended_total: usize,
    pub active_dags: usize,
    pub archived_dags: usize,
    pub running_nodes: usize,
    pub upcoming_schedules: usize,
}

/// Focused kernel board snapshot: ONLY Window Attention + Main-Session DAGs + Schedule Timeline.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoardSnapshot {
    pub windows: Vec<WindowAttentionView>,
    pub active_dags: Vec<BoardDag>,
    pub archived_dags: Vec<BoardDag>,
    /// Upcoming scheduled wakeups sorted chronologically ascending by `next_fire_at`.
    pub schedules: Vec<Schedule>,
    pub counts: BoardCounts,
    pub generated_at: DateTime<Utc>,
}

impl Runtime {
    /// Build a clean real-time snapshot combining:
    /// 1. Every window's live Attention (`current_focus` + LIFO `deferred_stack`),
    /// 2. Main-Session active & archived DAG graphs,
    /// 3. Chronological Schedule timeline.
    pub fn board_snapshot(&self, agent_filter: Option<&str>) -> Result<BoardSnapshot, DomainError> {
        let agent_clean = agent_filter.map(str::trim).filter(|s| !s.is_empty());

        let mut agents_list = self.agents.list().unwrap_or_default();
        if let Some(aid) = agent_clean {
            agents_list.retain(|a| a.id == aid);
        }
        let agent_names: HashMap<String, String> = agents_list
            .iter()
            .map(|a| (a.id.clone(), a.display_name().to_owned()))
            .collect();

        let stored_attentions = self.board.list_attentions(agent_clean, false)?;
        let mut att_map: HashMap<(String, String), WindowAttention> = stored_attentions
            .into_iter()
            .map(|w| ((w.agent_id.clone(), w.session_id.clone()), w))
            .collect();

        let forks = self.list_forks(agent_clean);
        let mut windows_map: HashMap<(String, String), WindowAttentionView> = HashMap::new();

        // Stale idle attention TTL: any non-running, non-DAG window whose attention has not been
        // touched for over 2 hours (e.g. orphaned after a crash/restart or engine switch) is
        // automatically pruned on snapshot read so finished goals never linger forever.
        let stale_idle_cutoff = Utc::now() - chrono::Duration::hours(2);

        // 1. Always include each agent's Main window.
        for cfg in &agents_list {
            let key = (cfg.id.clone(), MAIN_SESSION_ID.to_owned());
            let mut att = att_map
                .remove(&key)
                .unwrap_or_else(|| WindowAttention::empty(&cfg.id, MAIN_SESSION_ID));
            let running = self.is_session_active(&cfg.id, MAIN_SESSION_ID);
            let linked_to_dag = att
                .current_focus
                .as_ref()
                .and_then(|f| f.dag_id.as_ref())
                .is_some();
            if !running && !att.is_idle() && !linked_to_dag && att.updated_at < stale_idle_cutoff {
                let _ = self.board.clear_attention(&cfg.id, MAIN_SESSION_ID);
                att = WindowAttention::empty(&cfg.id, MAIN_SESSION_ID);
            }
            windows_map.insert(
                key,
                WindowAttentionView {
                    agent_id: cfg.id.clone(),
                    agent_name: cfg.display_name().to_owned(),
                    session_id: MAIN_SESSION_ID.to_owned(),
                    session_kind: "main".to_owned(),
                    running,
                    goal: String::new(),
                    current_focus: att.current_focus,
                    deferred_stack: att.deferred_stack,
                    updated_at: att.updated_at,
                },
            );
        }

        // 2. Include live running forks (plus any recently finished fork that still holds attention).
        for fork in &forks {
            let key = (fork.agent_id.clone(), fork.session_id.clone());
            let att = att_map.remove(&key);
            let is_running = fork.status == ForkRunStatus::Running;
            let has_att = att.as_ref().is_some_and(|a| !a.is_idle());
            if !is_running && !has_att {
                continue;
            }
            let att =
                att.unwrap_or_else(|| WindowAttention::empty(&fork.agent_id, &fork.session_id));
            let agent_name = agent_names
                .get(&fork.agent_id)
                .cloned()
                .unwrap_or_else(|| fork.agent_id.clone());
            windows_map.insert(
                key,
                WindowAttentionView {
                    agent_id: fork.agent_id.clone(),
                    agent_name,
                    session_id: fork.session_id.clone(),
                    session_kind: "fork".to_owned(),
                    running: is_running,
                    goal: fork.goal.clone(),
                    current_focus: att.current_focus,
                    deferred_stack: att.deferred_stack,
                    updated_at: att.updated_at,
                },
            );
        }

        // 3. Include any other non-idle window with stored attention (e.g. background or custom session).
        // Prune dead ephemeral background sessions (`bg-*`, `compact-*`) so crashed/restarted
        // gatekeeper/cron/compact workers do not linger as zombie parallel windows.
        for (key, att) in att_map {
            if att.is_idle() {
                continue;
            }
            let running = self.is_session_active(&att.agent_id, &att.session_id);
            let linked_to_dag = att
                .current_focus
                .as_ref()
                .and_then(|f| f.dag_id.as_ref())
                .is_some();
            if !running
                && (crate::domain::is_ephemeral_board_session_id(&att.session_id)
                    || (!linked_to_dag && att.updated_at < stale_idle_cutoff))
            {
                let _ = self.board.clear_attention(&att.agent_id, &att.session_id);
                continue;
            }
            let agent_name = agent_names
                .get(&att.agent_id)
                .cloned()
                .unwrap_or_else(|| att.agent_id.clone());
            let kind = if att.session_id == MAIN_SESSION_ID {
                "main"
            } else if att.session_id.starts_with("fork-") {
                "fork"
            } else {
                "background"
            };
            windows_map.insert(
                key,
                WindowAttentionView {
                    agent_id: att.agent_id,
                    agent_name,
                    session_id: att.session_id,
                    session_kind: kind.to_owned(),
                    running,
                    goal: String::new(),
                    current_focus: att.current_focus,
                    deferred_stack: att.deferred_stack,
                    updated_at: att.updated_at,
                },
            );
        }

        // 3b. Surface in-memory live turns that have no persisted (non-idle) `WindowAttention`
        // yet, so real `chat-*` / background windows are never under-reported.
        for (agent_id, session_id) in self.active_session_keys(agent_clean) {
            let key = (agent_id.clone(), session_id.clone());
            if windows_map.contains_key(&key) {
                continue;
            }
            let agent_name = agent_names
                .get(&agent_id)
                .cloned()
                .unwrap_or_else(|| agent_id.clone());
            let kind = if session_id == MAIN_SESSION_ID {
                "main"
            } else if session_id.starts_with("fork-") {
                "fork"
            } else {
                "background"
            };
            windows_map.insert(
                key,
                WindowAttentionView {
                    agent_id,
                    agent_name,
                    session_id,
                    session_kind: kind.to_owned(),
                    running: true,
                    goal: String::new(),
                    current_focus: None,
                    deferred_stack: Vec::new(),
                    updated_at: Utc::now(),
                },
            );
        }

        let mut windows: Vec<WindowAttentionView> = windows_map.into_values().collect();
        // Sort: main windows first (Hub first), then busy windows, then newest updated.
        windows.sort_by(|a, b| {
            let a_busy = a.current_focus.is_some() || a.running || !a.deferred_stack.is_empty();
            let b_busy = b.current_focus.is_some() || b.running || !b.deferred_stack.is_empty();
            (b.agent_id == crate::domain::HUB_AGENT_ID && b.session_kind == "main")
                .cmp(&(a.agent_id == crate::domain::HUB_AGENT_ID && a.session_kind == "main"))
                .then_with(|| b_busy.cmp(&a_busy))
                .then_with(|| (b.session_kind == "main").cmp(&(a.session_kind == "main")))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });

        let active_dags = self
            .board
            .list_dags(agent_clean, Some(DagStatus::Active), 24)?;
        let archived_dags = self
            .board
            .list_dags(agent_clean, Some(DagStatus::Archived), 20)?;

        let mut schedules = self
            .schedules
            .list(agent_clean, false, 32)
            .unwrap_or_default();
        schedules.sort_by_key(|s| s.next_fire_at);

        let busy_windows = windows
            .iter()
            .filter(|w| w.current_focus.is_some() || w.running)
            .count();
        let suspended_total: usize = windows.iter().map(|w| w.deferred_stack.len()).sum();
        let running_nodes: usize = active_dags
            .iter()
            .flat_map(|d| d.nodes.iter())
            .filter(|n| n.status == DagNodeStatus::Running)
            .count();

        let counts = BoardCounts {
            busy_windows,
            suspended_total,
            active_dags: active_dags.len(),
            archived_dags: archived_dags.len(),
            running_nodes,
            upcoming_schedules: schedules.len(),
        };

        Ok(BoardSnapshot {
            windows,
            active_dags,
            archived_dags,
            schedules,
            counts,
            generated_at: Utc::now(),
        })
    }

    // -------------------------------------------------------------------------
    // Window Attention Runtime Operations
    // -------------------------------------------------------------------------

    pub fn set_window_focus(
        &self,
        agent_id: &str,
        session_id: &str,
        title: &str,
        detail: Option<&str>,
        dag_id: Option<&str>,
        dag_node_id: Option<&str>,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<AttentionMutation, DomainError> {
        let mutation =
            self.board
                .set_focus(agent_id, session_id, title, detail, dag_id, dag_node_id)?;

        // Auto-bind & start linked DAG node if specified.
        if let (Some(did), Some(nid)) = (
            dag_id.map(str::trim).filter(|s| !s.is_empty()),
            dag_node_id.map(str::trim).filter(|s| !s.is_empty()),
        ) {
            if let Ok(Some(_)) = self.start_dag_node(did, nid, agent_id, session_id, events) {}
        }

        self.publish_event(
            agent_id,
            &events.cloned(),
            RuntimeEvent::AttentionUpdated {
                session_id: session_id.to_owned(),
                action: if mutation.pushed_previous.is_some() {
                    "switched".to_owned()
                } else {
                    "focused".to_owned()
                },
                current_focus: mutation
                    .state
                    .current_focus
                    .as_ref()
                    .map(|f| f.title.clone()),
                deferred_count: mutation.state.deferred_stack.len(),
            },
        );
        Ok(mutation)
    }

    pub fn complete_window_focus(
        &self,
        agent_id: &str,
        session_id: &str,
        summary: Option<&str>,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<(AttentionMutation, Option<DagNodeMutation>), DomainError> {
        let mutation = self.board.complete_focus(agent_id, session_id)?;
        let mut dag_update = None;

        if let Some(done_item) = &mutation.completed {
            if let (Some(did), Some(nid)) = (&done_item.dag_id, &done_item.dag_node_id) {
                let owns_active_node = self
                    .board
                    .get_dag(did)
                    .ok()
                    .flatten()
                    .and_then(|d| d.nodes.into_iter().find(|n| n.id == *nid))
                    .is_some_and(|n| {
                        !matches!(
                            n.status,
                            DagNodeStatus::Completed
                                | DagNodeStatus::Failed
                                | DagNodeStatus::Cancelled
                        ) && (n.window_session_id.is_empty()
                            || (n.window_agent_id == agent_id && n.window_session_id == session_id))
                    });
                if owns_active_node {
                    if let Ok(Some(dm)) =
                        self.finish_dag_node(did, nid, DagNodeStatus::Completed, summary, events)
                    {
                        dag_update = Some(dm);
                    }
                }
            }
        }
        // If another DAG-linked item was auto-popped from LIFO stack, start its node only if it
        // is not already finished or owned by a different window.
        if let Some(next_item) = &mutation.popped_next {
            if let (Some(did), Some(nid)) = (&next_item.dag_id, &next_item.dag_node_id) {
                let can_start = self
                    .board
                    .get_dag(did)
                    .ok()
                    .flatten()
                    .and_then(|d| d.nodes.into_iter().find(|n| n.id == *nid))
                    .is_some_and(|n| {
                        matches!(n.status, DagNodeStatus::Pending | DagNodeStatus::Ready)
                            && (n.window_session_id.is_empty()
                                || (n.window_agent_id == agent_id
                                    && n.window_session_id == session_id))
                    });
                if can_start {
                    let _ = self.start_dag_node(did, nid, agent_id, session_id, events);
                }
            }
        }

        self.publish_event(
            agent_id,
            &events.cloned(),
            RuntimeEvent::AttentionUpdated {
                session_id: session_id.to_owned(),
                action: if mutation.popped_next.is_some() {
                    "resumed".to_owned()
                } else {
                    "cleared".to_owned()
                },
                current_focus: mutation
                    .state
                    .current_focus
                    .as_ref()
                    .map(|f| f.title.clone()),
                deferred_count: mutation.state.deferred_stack.len(),
            },
        );
        Ok((mutation, dag_update))
    }

    pub fn clear_window_attention(
        &self,
        agent_id: &str,
        session_id: &str,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<WindowAttention, DomainError> {
        let state = self.board.clear_attention(agent_id, session_id)?;
        self.publish_event(
            agent_id,
            &events.cloned(),
            RuntimeEvent::AttentionUpdated {
                session_id: session_id.to_owned(),
                action: "cleared_all".to_owned(),
                current_focus: None,
                deferred_count: 0,
            },
        );
        Ok(state)
    }

    // -------------------------------------------------------------------------
    // Main-Session DAG Runtime Operations
    // -------------------------------------------------------------------------

    pub fn create_dag(
        &self,
        req: CreateDagRequest,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<BoardDag, DomainError> {
        let dag = self.board.create_dag(req)?;
        let publisher = if dag.owner_agent_id.is_empty() {
            crate::domain::HUB_AGENT_ID.to_owned()
        } else {
            dag.owner_agent_id.clone()
        };
        self.publish_event(
            &publisher,
            &events.cloned(),
            RuntimeEvent::BoardUpdated {
                action: "dag_created".to_owned(),
                dag_id: dag.id.clone(),
                owner_agent_id: dag.owner_agent_id.clone(),
                status: dag.status.as_str().to_owned(),
            },
        );
        Ok(dag)
    }

    pub fn add_dag_node(
        &self,
        dag_id: &str,
        spec: CreateDagNodeSpec,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<BoardDag, DomainError> {
        let dag = self.board.add_dag_node(dag_id, spec)?;
        let publisher = if dag.owner_agent_id.is_empty() {
            crate::domain::HUB_AGENT_ID.to_owned()
        } else {
            dag.owner_agent_id.clone()
        };
        self.publish_event(
            &publisher,
            &events.cloned(),
            RuntimeEvent::BoardUpdated {
                action: "dag_node_added".to_owned(),
                dag_id: dag.id.clone(),
                owner_agent_id: dag.owner_agent_id.clone(),
                status: dag.status.as_str().to_owned(),
            },
        );
        Ok(dag)
    }

    pub fn start_dag_node(
        &self,
        dag_id: &str,
        node_id: &str,
        window_agent_id: &str,
        window_session_id: &str,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Option<DagNodeMutation>, DomainError> {
        let Some(mutation) =
            self.board
                .start_dag_node(dag_id, node_id, window_agent_id, window_session_id)?
        else {
            return Ok(None);
        };
        let publisher = if mutation.dag.owner_agent_id.is_empty() {
            crate::domain::HUB_AGENT_ID.to_owned()
        } else {
            mutation.dag.owner_agent_id.clone()
        };
        self.publish_event(
            &publisher,
            &events.cloned(),
            RuntimeEvent::BoardUpdated {
                action: "dag_node_started".to_owned(),
                dag_id: mutation.dag.id.clone(),
                owner_agent_id: mutation.dag.owner_agent_id.clone(),
                status: mutation.dag.status.as_str().to_owned(),
            },
        );
        Ok(Some(mutation))
    }

    pub fn finish_dag_node(
        &self,
        dag_id: &str,
        node_id: &str,
        status: DagNodeStatus,
        result_summary: Option<&str>,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Option<DagNodeMutation>, DomainError> {
        let Some(mutation) = self
            .board
            .finish_dag_node(dag_id, node_id, status, result_summary)?
        else {
            return Ok(None);
        };
        let publisher = if mutation.dag.owner_agent_id.is_empty() {
            crate::domain::HUB_AGENT_ID.to_owned()
        } else {
            mutation.dag.owner_agent_id.clone()
        };
        self.publish_event(
            &publisher,
            &events.cloned(),
            RuntimeEvent::BoardUpdated {
                action: if mutation.dag_auto_archived {
                    "dag_archived".to_owned()
                } else {
                    "dag_node_finished".to_owned()
                },
                dag_id: mutation.dag.id.clone(),
                owner_agent_id: mutation.dag.owner_agent_id.clone(),
                status: mutation.dag.status.as_str().to_owned(),
            },
        );
        Ok(Some(mutation))
    }

    pub fn archive_dag(
        &self,
        dag_id: &str,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Option<BoardDag>, DomainError> {
        let Some(dag) = self.board.archive_dag(dag_id)? else {
            return Ok(None);
        };
        let publisher = if dag.owner_agent_id.is_empty() {
            crate::domain::HUB_AGENT_ID.to_owned()
        } else {
            dag.owner_agent_id.clone()
        };
        self.publish_event(
            &publisher,
            &events.cloned(),
            RuntimeEvent::BoardUpdated {
                action: "dag_archived".to_owned(),
                dag_id: dag.id.clone(),
                owner_agent_id: dag.owner_agent_id.clone(),
                status: dag.status.as_str().to_owned(),
            },
        );
        Ok(Some(dag))
    }

    pub fn delete_dag(
        &self,
        dag_id: &str,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<bool, DomainError> {
        let owner = self
            .board
            .get_dag(dag_id)?
            .map(|d| d.owner_agent_id)
            .unwrap_or_default();
        let deleted = self.board.delete_dag(dag_id)?;
        if deleted {
            let publisher = if owner.is_empty() {
                crate::domain::HUB_AGENT_ID.to_owned()
            } else {
                owner.clone()
            };
            self.publish_event(
                &publisher,
                &events.cloned(),
                RuntimeEvent::BoardUpdated {
                    action: "dag_deleted".to_owned(),
                    dag_id: dag_id.to_owned(),
                    owner_agent_id: owner,
                    status: "deleted".to_owned(),
                },
            );
        }
        Ok(deleted)
    }

    // -------------------------------------------------------------------------
    // Native Tool Executors (`window_attention` + Main-Session-Only `dag_board`)
    // -------------------------------------------------------------------------

    pub(in crate::runtime) fn exec_window_attention(
        &self,
        agent: &AgentConfig,
        session_id: &str,
        args: &Value,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("get")
            .trim()
            .to_ascii_lowercase();

        match action.as_str() {
            "get" | "status" => match self.board.get_attention(&agent.id, session_id) {
                Ok(state) => ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "action": "get",
                    "attention": state,
                })),
                Err(e) => ToolExecutionOutput::err(e.to_string()),
            },
            "focus" | "set" | "switch" => {
                let Some(title) = args
                    .get("title")
                    .or_else(|| args.get("task"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err(
                        "`window_attention(action=\"focus\")` requires `title`",
                    );
                };
                let detail = args.get("detail").and_then(Value::as_str);
                let dag_id = args.get("dag_id").and_then(Value::as_str);
                let dag_node_id = args.get("dag_node_id").and_then(Value::as_str);
                match self.set_window_focus(
                    &agent.id,
                    session_id,
                    title,
                    detail,
                    dag_id,
                    dag_node_id,
                    events,
                ) {
                    Ok(mut_res) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": if mut_res.pushed_previous.is_some() { "switched" } else { "focused" },
                        "attention": mut_res.state,
                        "pushed_previous": mut_res.pushed_previous,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "complete" | "clear" | "done" => {
                let summary = args
                    .get("summary")
                    .or_else(|| args.get("result_summary"))
                    .and_then(Value::as_str);
                match self.complete_window_focus(&agent.id, session_id, summary, events) {
                    Ok((mut_res, dag_update)) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "complete",
                        "attention": mut_res.state,
                        "completed": mut_res.completed,
                        "resumed_next": mut_res.popped_next,
                        "dag_update": dag_update,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "clear_all" => match self.clear_window_attention(&agent.id, session_id, events) {
                Ok(state) => ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "action": "clear_all",
                    "attention": state,
                })),
                Err(e) => ToolExecutionOutput::err(e.to_string()),
            },
            other => ToolExecutionOutput::err(format!(
                "unknown window_attention action `{other}` (expected get|focus|switch|complete|clear_all)"
            )),
        }
    }

    /// Open a local HTML project, localhost dev server, or web URL inside the user's built-in
    /// Astmora Workbench Browser panel (streams `RuntimeEvent::BrowserOpen` to all connected clients).
    pub(in crate::runtime) fn exec_workbench_browser(
        &self,
        agent: &AgentConfig,
        session_id: &str,
        base_cwd: &std::path::Path,
        args: &Value,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> ToolExecutionOutput {
        let raw_path = args
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let raw_url = args
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let custom_title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let effective_path = raw_path.or_else(|| raw_url.and_then(|u| u.strip_prefix("file://")));

        let (preview_url, display_url, fallback_title) = if let Some(p_raw) = effective_path {
            let mut candidate = super::tools::resolve_path(p_raw, base_cwd);
            if candidate.is_dir() {
                let idx = candidate.join("index.html");
                if idx.exists() {
                    candidate = idx;
                }
            }
            if !candidate.exists() {
                return ToolExecutionOutput::err(format!(
                    "preview path does not exist: {}",
                    candidate.display()
                ));
            }
            let canon = candidate.canonicalize().unwrap_or(candidate);
            let abs_str = canon.to_string_lossy().replace('\\', "/");
            let trimmed_abs = abs_str.trim_start_matches('/');
            let encoded = trimmed_abs
                .split('/')
                .map(encode_uri_segment)
                .collect::<Vec<_>>()
                .join("/");
            let fname = canon
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("preview")
                .to_owned();
            // Extract `<title>` quickly for HTML files when custom title isn't provided.
            let html_title = if custom_title.is_none()
                && matches!(
                    canon
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .as_deref(),
                    Some("html" | "htm")
                ) {
                std::fs::read_to_string(&canon)
                    .ok()
                    .and_then(|src| extract_html_title(&src))
            } else {
                None
            };
            (
                format!("/api/preview/fs/{encoded}"),
                abs_str,
                html_title.unwrap_or(fname),
            )
        } else if let Some(u_raw) = raw_url {
            let normalized = if u_raw.starts_with('/') {
                u_raw.to_owned()
            } else if u_raw.starts_with(':') {
                format!("http://127.0.0.1{u_raw}")
            } else if u_raw.starts_with("http://") || u_raw.starts_with("https://") {
                u_raw.to_owned()
            } else if u_raw.starts_with("localhost")
                || u_raw.starts_with("127.0.0.1")
                || u_raw.starts_with("0.0.0.0")
            {
                format!("http://{u_raw}")
            } else {
                format!("https://{u_raw}")
            };

            if let Some((port, rest)) = extract_localhost_proxy_target(&normalized) {
                let rest_clean = rest.trim_start_matches('/');
                let proxy_url = if rest_clean.is_empty() {
                    format!("/api/preview/proxy/{port}/")
                } else {
                    format!("/api/preview/proxy/{port}/{rest_clean}")
                };
                (proxy_url, normalized.clone(), format!("localhost:{port}"))
            } else {
                (normalized.clone(), normalized.clone(), normalized)
            }
        } else {
            return ToolExecutionOutput::err(
                "`workbench_browser` requires `path` (local HTML/project) or `url` (http/https/localhost)",
            );
        };

        let title = custom_title.unwrap_or(fallback_title);
        self.publish_event(
            &agent.id,
            &events.cloned(),
            RuntimeEvent::BrowserOpen {
                session_id: session_id.to_owned(),
                url: preview_url.clone(),
                display_url: display_url.clone(),
                title: title.clone(),
            },
        );
        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "url": preview_url,
            "display_url": display_url,
            "title": title,
            "message": "Opened directly inside the user's Astmora Workbench Browser panel (no external xdg-open needed).",
        }))
    }

    pub(in crate::runtime) fn exec_dag_board(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        args: &Value,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> ToolExecutionOutput {
        if session.kind != SessionKind::Main {
            return ToolExecutionOutput::err(
                "`dag_board` is only available on Main sessions; sub-windows only manage `window_attention`.",
            );
        }

        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("list")
            .trim()
            .to_ascii_lowercase();

        match action.as_str() {
            "list" | "snapshot" => {
                let scope_all = args
                    .get("all_agents")
                    .and_then(Value::as_bool)
                    .unwrap_or(agent.is_hub);
                let owner = if scope_all {
                    None
                } else {
                    Some(agent.id.as_str())
                };
                match self.board_snapshot(owner) {
                    Ok(snap) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "list",
                        "board": snap,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "create" => {
                let Some(title) = args
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("`dag_board(action=\"create\")` requires `title`");
                };
                let raw_nodes: Vec<crate::runtime::wave_scheduler::PlanDagNodeInput> = args
                    .get("nodes")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                if raw_nodes.is_empty() {
                    return ToolExecutionOutput::err(
                        "`dag_board(action=\"create\")` requires non-empty `nodes` array",
                    );
                }
                let parsed =
                    crate::runtime::wave_scheduler::parse_plan_node_specs(&raw_nodes, false);
                let nodes: Vec<CreateDagNodeSpec> =
                    parsed.iter().map(|(s, _)| s.clone()).collect();
                match self.create_dag(
                    CreateDagRequest {
                        id: None,
                        title: title.to_owned(),
                        detail: args
                            .get("detail")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        owner_agent_id: agent.id.clone(),
                        session_id: session.id.clone(),
                        nodes,
                    },
                    events,
                ) {
                    Ok(dag) => {
                        for (node, (_, meta)) in dag.nodes.iter().zip(parsed.iter()) {
                            let _ = self.board.set_dag_node_plan_meta(&dag.id, &node.id, meta);
                        }
                        let final_dag = self.board.get_dag(&dag.id).ok().flatten().unwrap_or(dag);
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "action": "create",
                            "dag": final_dag,
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "add_node" => {
                let Some(dag_id) = args
                    .get("dag_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: dag_id");
                };
                let Some(title) = args
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: title");
                };
                let depends_on = string_vec_arg(args, "depends_on").unwrap_or_default();
                match self.add_dag_node(
                    dag_id,
                    CreateDagNodeSpec {
                        id: args
                            .get("node_id")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        title: title.to_owned(),
                        detail: args
                            .get("detail")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        depends_on,
                    },
                    events,
                ) {
                    Ok(dag) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "add_node",
                        "dag": dag,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "start_node" => {
                let Some(dag_id) = args
                    .get("dag_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: dag_id");
                };
                let Some(node_id) = args
                    .get("node_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: node_id");
                };
                let win_agent = args
                    .get("window_agent_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&agent.id);
                let win_session = args
                    .get("window_session_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&session.id);
                match self.start_dag_node(dag_id, node_id, win_agent, win_session, events) {
                    Ok(Some(m)) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "start_node",
                        "mutation": m,
                    })),
                    Ok(None) => ToolExecutionOutput::err(format!(
                        "DAG or node not found: {dag_id}/{node_id}"
                    )),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "complete_node" | "fail_node" => {
                let Some(dag_id) = args
                    .get("dag_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: dag_id");
                };
                let Some(node_id) = args
                    .get("node_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: node_id");
                };
                let status = if action == "fail_node" {
                    DagNodeStatus::Failed
                } else {
                    DagNodeStatus::Completed
                };
                let summary = args
                    .get("result_summary")
                    .or_else(|| args.get("summary"))
                    .and_then(Value::as_str);
                match self.finish_dag_node(dag_id, node_id, status, summary, events) {
                    Ok(Some(m)) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": action,
                        "mutation": m,
                    })),
                    Ok(None) => ToolExecutionOutput::err(format!(
                        "DAG or node not found: {dag_id}/{node_id}"
                    )),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "archive" => {
                let Some(dag_id) = args
                    .get("dag_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: dag_id");
                };
                match self.archive_dag(dag_id, events) {
                    Ok(Some(dag)) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "archive",
                        "dag": dag,
                    })),
                    Ok(None) => ToolExecutionOutput::err(format!("DAG not found: {dag_id}")),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "delete" => {
                let Some(dag_id) = args
                    .get("dag_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: dag_id");
                };
                match self.delete_dag(dag_id, events) {
                    Ok(true) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "delete",
                        "deleted": true,
                        "dag_id": dag_id,
                    })),
                    Ok(false) => ToolExecutionOutput::err(format!("DAG not found: {dag_id}")),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "unknown dag_board action `{other}` (expected list|create|add_node|start_node|complete_node|fail_node|archive|delete)"
            )),
        }
    }

    /// Build a compact KV-cache-safe `<board-state>` tail digest (Main/Background sessions only):
    /// - Hub Roster (if Hub)
    /// - Window Attention (`current_focus` + LIFO `deferred_stack`)
    /// - Active DAGs (with executing window & start/end status)
    /// - Next upcoming schedules
    pub(super) fn build_turn_board_and_roster_digest(
        &self,
        agent: &AgentConfig,
        session_id: &str,
    ) -> Option<String> {
        let mode = self.board_context_mode();
        match mode {
            BoardContextMode::Off => return None,
            BoardContextMode::HubOnly if !agent.is_hub => return None,
            _ => {}
        }

        let mut sections: Vec<String> = Vec::new();

        if agent.is_hub {
            if let Ok(all_agents) = self.agents.list() {
                let specialists: Vec<String> = all_agents
                    .into_iter()
                    .filter(|a| !a.is_hub)
                    .take(12)
                    .map(|a| {
                        let plugins = if a.plugins.is_empty() {
                            "-".to_owned()
                        } else {
                            a.plugins.join(",")
                        };
                        let live = if self.is_agent_active(&a.id) { "*" } else { "" };
                        format!(
                            "`{}{}` ({}; plugins=[{}])",
                            a.id,
                            live,
                            a.display_name(),
                            plugins
                        )
                    })
                    .collect();
                let blueprints: Vec<String> = self
                    .capabilities
                    .list_blueprints()
                    .unwrap_or_default()
                    .into_iter()
                    .take(10)
                    .map(|b| format!("`{}`", b.id))
                    .collect();

                let mut hub_lines = Vec::new();
                if !specialists.is_empty() {
                    hub_lines.push(format!("- 已孵化专家：{}", specialists.join("、")));
                } else {
                    hub_lines.push("- 已孵化专家：暂无（可直接按蓝图 `agent_foundry(create_from_blueprint)` 孵化）".to_owned());
                }
                if !blueprints.is_empty() {
                    hub_lines.push(format!("- 可用蓝图：{}", blueprints.join(", ")));
                }
                sections.push(format!("### Hub Roster\n{}", hub_lines.join("\n")));
            }
        }

        if let Ok(att) = self.board.get_attention(&agent.id, session_id) {
            if !att.is_idle() {
                let mut lines = Vec::new();
                if let Some(f) = &att.current_focus {
                    lines.push(format!("- 当前焦点：{}", compact_one_line(&f.title, 80)));
                }
                if !att.deferred_stack.is_empty() {
                    let queued: Vec<String> = att
                        .deferred_stack
                        .iter()
                        .rev()
                        .take(5)
                        .map(|i| compact_one_line(&i.title, 48))
                        .collect();
                    lines.push(format!(
                        "- 挂起待续（LIFO 栈顶优先，{} 项）：{}",
                        att.deferred_stack.len(),
                        queued.join(" -> ")
                    ));
                }
                sections.push(format!("### Window Attention\n{}", lines.join("\n")));
            }
        }

        let agent_scope = if agent.is_hub {
            None
        } else {
            Some(agent.id.as_str())
        };
        if let Ok(snap) = self.board_snapshot(agent_scope) {
            if !snap.active_dags.is_empty() {
                let mut lines = Vec::new();
                for dag in snap.active_dags.iter().take(3) {
                    let done_n = dag
                        .nodes
                        .iter()
                        .filter(|n| n.status.is_terminal_success())
                        .count();
                    lines.push(format!(
                        "- DAG `{}` ({}): {}/{} 已结束",
                        dag.id,
                        compact_one_line(&dag.title, 60),
                        done_n,
                        dag.nodes.len()
                    ));
                    for n in dag.nodes.iter().take(8) {
                        let win = if n.window_session_id.is_empty() {
                            "-".to_owned()
                        } else {
                            format!("{}:{}", n.window_agent_id, n.window_session_id)
                        };
                        lines.push(format!(
                            "  - [{}] `{}` (win={}): {}",
                            n.status.as_str(),
                            n.id,
                            win,
                            compact_one_line(&n.title, 60)
                        ));
                    }
                }
                sections.push(format!("### Active DAGs\n{}", lines.join("\n")));
            }
            if !snap.schedules.is_empty() {
                let sched_lines: Vec<String> = snap
                    .schedules
                    .iter()
                    .take(3)
                    .map(|s| {
                        format!(
                            "- `{}` @ {}: {}",
                            s.id,
                            s.next_fire_at.format("%m-%d %H:%M UTC"),
                            compact_one_line(&s.content, 60)
                        )
                    })
                    .collect();
                sections.push(format!("### Schedule Timeline\n{}", sched_lines.join("\n")));
            }
        }

        if sections.is_empty() {
            None
        } else {
            Some(format!(
                "<board-state>\n{}\n</board-state>",
                sections.join("\n\n")
            ))
        }
    }
}

fn string_vec_arg(args: &Value, key: &str) -> Option<Vec<String>> {
    args.get(key).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    })
}

pub(super) fn compact_one_line(raw: &str, max_chars: usize) -> String {
    let single = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        return single;
    }
    let mut out: String = single.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn encode_uri_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let after_open = html.get(start..)?;
    let close_bracket = after_open.find('>')?;
    let content_start = start + close_bracket + 1;
    let end_rel = lower.get(content_start..)?.find("</title>")?;
    let raw = html.get(content_start..content_start + end_rel)?.trim();
    if raw.is_empty() {
        None
    } else {
        Some(compact_one_line(raw, 48))
    }
}

fn extract_localhost_proxy_target(url: &str) -> Option<(u16, String)> {
    let after = url.strip_prefix("http://")?;
    let (host_port, rest) = match after.find('/') {
        Some(idx) => (&after[..idx], &after[idx..]),
        None => (after, "/"),
    };
    let (host, port_str) = host_port.split_once(':')?;
    if !matches!(host, "localhost" | "127.0.0.1" | "0.0.0.0") {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    Some((port, rest.to_owned()))
}
