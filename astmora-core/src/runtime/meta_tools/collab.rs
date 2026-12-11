use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::domain::{AgentConfig, HotSession, HUB_AGENT_ID};

use super::str_arg;
use crate::runtime::{
    engine::{CollabTrace, Runtime, MAX_COLLAB_HOPS},
    events::RuntimeEvent,
    fork::PendingForkCallback,
    tools::ToolExecutionOutput,
};

impl Runtime {
    /// Derived-agent cross-agent collaboration tool (`collab_send`):
    /// - Default star-topology upward escalation to `intelligence-hub` (always permitted).
    /// - Static symmetric peer allowlist (`collab_peers`).
    /// - Task-scoped temporary direct link authorized by `intelligence-hub` (`direct_links`).
    /// - Enforces hop ceiling (`MAX_COLLAB_HOPS`) and sync cycle detection (`CollabTrace`).
    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) async fn exec_collab_send(
        &self,
        caller: &AgentConfig,
        caller_session: &HotSession,
        args: &Value,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        collab_trace: &CollabTrace,
    ) -> ToolExecutionOutput {
        let action = str_arg(args, "action")
            .unwrap_or("send")
            .to_ascii_lowercase();

        match action.as_str() {
            "list_peers" => self.exec_collab_list_peers(caller),
            "send" => {
                self.exec_collab_send_message(
                    caller,
                    caller_session,
                    args,
                    events,
                    cancel_rx,
                    collab_trace,
                )
                .await
            }
            other => ToolExecutionOutput::err(format!(
                "invalid collab_send action '{other}' (expected 'send' or 'list_peers')"
            )),
        }
    }

    fn exec_collab_list_peers(&self, caller: &AgentConfig) -> ToolExecutionOutput {
        let all_agents = match self.agents.list() {
            Ok(list) => list,
            Err(e) => return ToolExecutionOutput::err(e.to_string()),
        };
        let active_links = match self.collab.list_links(Some(&caller.id), None, false, 100) {
            Ok(links) => links,
            Err(e) => return ToolExecutionOutput::err(e.to_string()),
        };

        let mut peers = Vec::new();
        // Always list `intelligence-hub` first as the default star-topology escalation hub.
        if let Some(hub) = all_agents.iter().find(|a| a.is_hub || a.id == HUB_AGENT_ID) {
            peers.push(json!({
                "agent_id": hub.id,
                "name": hub.name,
                "description": hub.description,
                "route": "star_to_hub",
                "reason": "Default star-topology hub (always reachable for escalation, forging new capabilities, or cross-domain orchestration).",
            }));
        }

        for other in &all_agents {
            if other.id == caller.id || other.is_hub || other.id == HUB_AGENT_ID {
                continue;
            }
            let is_static_peer = caller.collab_peers.iter().any(|p| p == &other.id)
                || other.collab_peers.iter().any(|p| p == &caller.id);
            let peer_links: Vec<_> = active_links
                .iter()
                .filter(|l| l.agent_a == other.id || l.agent_b == other.id)
                .collect();

            if is_static_peer {
                peers.push(json!({
                    "agent_id": other.id,
                    "name": other.name,
                    "description": other.description,
                    "route": "static_peer",
                    "owned_projects": other.owned_projects,
                    "active_direct_links": peer_links,
                }));
            } else if let Some(primary) = peer_links.first() {
                peers.push(json!({
                    "agent_id": other.id,
                    "name": other.name,
                    "description": other.description,
                    "route": "direct_link",
                    "link_id": primary.id,
                    "task_id": primary.task_id,
                    "reason": primary.reason,
                    "expires_at": primary.expires_at,
                    "owned_projects": other.owned_projects,
                    "active_direct_links": peer_links,
                }));
            }
        }

        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "self_agent_id": caller.id,
            "star_hub": HUB_AGENT_ID,
            "peers": peers,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn exec_collab_send_message(
        &self,
        caller: &AgentConfig,
        caller_session: &HotSession,
        args: &Value,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        collab_trace: &CollabTrace,
    ) -> ToolExecutionOutput {
        let Some(target_id) = str_arg(args, "to")
            .or_else(|| str_arg(args, "target_agent_id"))
            .or_else(|| str_arg(args, "agent_id"))
        else {
            return ToolExecutionOutput::err("missing required parameter: to");
        };
        if target_id == caller.id {
            return ToolExecutionOutput::err(
                "cannot collab_send to yourself; use `session_open` for self-forking",
            );
        }
        let target_agent = match self.agents.get(target_id) {
            Ok(a) => a,
            Err(e) => return ToolExecutionOutput::err(e.to_string()),
        };
        let Some(message_text) = str_arg(args, "message").or_else(|| str_arg(args, "task")) else {
            return ToolExecutionOutput::err("missing required parameter: message");
        };

        let session_mode = str_arg(args, "session_mode")
            .unwrap_or("isolated")
            .to_ascii_lowercase();
        if !matches!(session_mode.as_str(), "isolated" | "main") {
            return ToolExecutionOutput::err(format!(
                "invalid session_mode '{session_mode}' (expected 'isolated' or 'main')"
            ));
        }
        let background = args
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let capability = str_arg(args, "capability").map(ToOwned::to_owned);

        // Star-topology + two legal direct-link bypasses enforcement.
        let (route, matched_link) = if target_agent.is_hub || target_agent.id == HUB_AGENT_ID {
            ("star_to_hub".to_owned(), None)
        } else if caller.collab_peers.iter().any(|p| p == &target_agent.id)
            || target_agent.collab_peers.iter().any(|p| p == &caller.id)
        {
            ("static_peer".to_owned(), None)
        } else {
            match self
                .collab
                .find_active_link(&caller.id, &target_agent.id, Utc::now())
            {
                Ok(Some(link)) => ("direct_link".to_owned(), Some(link)),
                Ok(None) => {
                    return ToolExecutionOutput::err(format!(
                        "direct collaboration between '{}' and '{}' is not authorized (neither in static `collab_peers` nor covered by an active Hub `direct_link`). Escalate via `collab_send(to: \"intelligence-hub\", message: \"...\")` instead.",
                        caller.id, target_agent.id
                    ));
                }
                Err(e) => return ToolExecutionOutput::err(e.to_string()),
            }
        };

        // Storm ceiling & synchronous deadlock/cycle prevention.
        if collab_trace.hops >= MAX_COLLAB_HOPS {
            return ToolExecutionOutput::err(format!(
                "cross-agent hop limit reached ({} >= max {} hops; chain: {} -> {}); conclude and return your result directly instead of forwarding further",
                collab_trace.hops,
                MAX_COLLAB_HOPS,
                collab_trace.chain_display(),
                caller.id
            ));
        }
        if !background && collab_trace.contains(&target_agent.id) {
            return ToolExecutionOutput::err(format!(
                "sync cycle detected: '{}' is already waiting in the current collaboration chain ({} -> {}); return your response directly to the caller, or use `background: true` if an asynchronous follow-up is intended",
                target_agent.id,
                collab_trace.chain_display(),
                caller.id
            ));
        }

        let task_id = str_arg(args, "task_id")
            .map(ToOwned::to_owned)
            .or_else(|| matched_link.as_ref().map(|l| l.task_id.clone()))
            .unwrap_or_else(|| format!("col_{}", &Uuid::new_v4().simple().to_string()[..10]));
        let link_id = matched_link.as_ref().map(|l| l.id.clone());
        let next_trace = collab_trace.next_hop(&caller.id);

        let envelope = if target_agent.is_hub || target_agent.id == HUB_AGENT_ID {
            format!(
                "[Escalation from derived agent `{}` · task_id={}]\n{}\n\n\
                 (Note: `{}` is awaiting your response on this task. Reply directly with your answer or resolution; \
                 if you delegate to a specialist or open a task `direct_link`, include the relevant agent_id, link_id/task_id, and conclusion in your reply.)",
                caller.id, task_id, message_text, caller.id
            )
        } else {
            let link_part = link_id
                .as_deref()
                .map(|lid| format!(" · link_id={lid}"))
                .unwrap_or_default();
            format!(
                "[Collab message from `{}` · route={}{} · task_id={}]\n{}",
                caller.id, route, link_part, task_id, message_text
            )
        };

        let _ = self.archive.record_event(
            &caller.id,
            &caller_session.id,
            "collab_message",
            &json!({
                "from_agent_id": caller.id,
                "to_agent_id": target_agent.id,
                "route": route,
                "task_id": task_id,
                "link_id": link_id,
                "session_mode": session_mode,
                "background": background,
                "message": message_text,
            }),
        );
        self.publish_event(
            &caller.id,
            &events.cloned(),
            RuntimeEvent::CollabMessage {
                from_agent_id: caller.id.clone(),
                to_agent_id: target_agent.id.clone(),
                route: route.clone(),
                task_id: task_id.clone(),
                session_mode: session_mode.clone(),
                background,
                message: message_text.to_owned(),
            },
        );

        if background {
            let runtime = self.clone();
            let caller_id = caller.id.clone();
            let target_id_owned = target_agent.id.clone();
            let route_owned = route.clone();
            let task_id_owned = task_id.clone();
            let mode_owned = session_mode.clone();
            let capability_owned = capability.clone();
            let message_owned = message_text.to_owned();
            let callback_session_id = crate::runtime::fork::resolve_async_callback_session(
                &caller.id,
                &caller_session.id,
                None,
            );
            let callback_sid_owned = callback_session_id.clone();

            let bg_guard = self.begin_background_job();
            tokio::spawn(async move {
                let _bg_guard = bg_guard;
                let res = runtime
                    .run_delegated_turn(
                        target_agent,
                        &mode_owned,
                        &envelope,
                        capability_owned.as_deref(),
                        None,
                        None,
                        next_trace,
                        None,
                        None,
                    )
                    .await;
                let (ok, sid, reply_text) = match res {
                    Ok((sid, content)) => (true, sid, content),
                    Err(err) => (false, mode_owned.clone(), err.to_string()),
                };
                let _ = runtime.archive.record_event(
                    &caller_id,
                    &callback_sid_owned,
                    "collab_reply",
                    &json!({
                        "from_agent_id": target_id_owned,
                        "to_agent_id": caller_id,
                        "route": route_owned,
                        "task_id": task_id_owned,
                        "session_id": sid,
                        "ok": ok,
                        "reply": reply_text,
                    }),
                );
                runtime.publish_event(
                    &caller_id,
                    &None,
                    RuntimeEvent::CollabReply {
                        from_agent_id: target_id_owned.clone(),
                        to_agent_id: caller_id.clone(),
                        task_id: task_id_owned.clone(),
                        session_id: sid,
                        ok,
                        reply: reply_text.clone(),
                    },
                );
                // Route async collaboration callbacks via resolve_async_callback_session so Hub
                // callbacks land in the calling execution brain (or `brain-dispatch`) instead of `main`.
                runtime.enqueue_parent_callback(
                    &caller_id,
                    &callback_sid_owned,
                    PendingForkCallback {
                        session_id: task_id_owned,
                        engine: format!("collab:{route_owned}:{mode_owned}"),
                        capability: capability_owned,
                        from_agent_id: Some(target_id_owned),
                        goal: message_owned,
                        ok,
                        summary: reply_text,
                        finished_at: Utc::now(),
                    },
                );
            });

            return ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "status": "running",
                "from_agent_id": caller.id,
                "to_agent_id": target_id,
                "route": route,
                "task_id": task_id,
                "link_id": link_id,
                "session_mode": session_mode,
                "callback_session": callback_session_id,
                "background": true,
                "message": format!("Collaboration message sent asynchronously; the reply will flow back to session `{callback_session_id}` automatically upon completion."),
            }));
        }

        match Box::pin(self.run_delegated_turn(
            target_agent,
            &session_mode,
            &envelope,
            capability.as_deref(),
            None,
            Some(cancel_rx),
            next_trace,
            None,
            None,
        ))
        .await
        {
            Ok((target_sid, reply)) => {
                let _ = self.archive.record_event(
                    &caller.id,
                    &caller_session.id,
                    "collab_reply",
                    &json!({
                        "from_agent_id": target_id,
                        "to_agent_id": caller.id,
                        "route": route,
                        "task_id": task_id,
                        "link_id": link_id,
                        "session_id": target_sid,
                        "ok": true,
                        "reply": reply,
                    }),
                );
                self.publish_event(
                    &caller.id,
                    &events.cloned(),
                    RuntimeEvent::CollabReply {
                        from_agent_id: target_id.to_owned(),
                        to_agent_id: caller.id.clone(),
                        task_id: task_id.clone(),
                        session_id: target_sid.clone(),
                        ok: true,
                        reply: reply.clone(),
                    },
                );
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "from_agent_id": caller.id,
                    "to_agent_id": target_id,
                    "route": route,
                    "task_id": task_id,
                    "link_id": link_id,
                    "session_id": target_sid,
                    "session_mode": session_mode,
                    "background": false,
                    "reply": reply,
                }))
            }
            Err(e) => {
                let err_str = e.to_string();
                let _ = self.archive.record_event(
                    &caller.id,
                    &caller_session.id,
                    "collab_reply",
                    &json!({
                        "from_agent_id": target_id,
                        "to_agent_id": caller.id,
                        "route": route,
                        "task_id": task_id,
                        "link_id": link_id,
                        "ok": false,
                        "error": err_str,
                    }),
                );
                self.publish_event(
                    &caller.id,
                    &events.cloned(),
                    RuntimeEvent::CollabReply {
                        from_agent_id: target_id.to_owned(),
                        to_agent_id: caller.id.clone(),
                        task_id: task_id.clone(),
                        session_id: session_mode,
                        ok: false,
                        reply: err_str.clone(),
                    },
                );
                ToolExecutionOutput::err(format!("collab_send to {target_id} failed: {err_str}"))
            }
        }
    }
}
