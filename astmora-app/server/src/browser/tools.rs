#![allow(unused_imports)]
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

use super::cdp::{
    inspect_element_js, map_key_combo, page_snapshot_js, resolve_cdp_ws_url,
    split_text_pseudo_selector_js, CdpClient, CdpEvent, ManagedChrome,
};

use super::*;
use super::tools_helpers::browser_control_tool_def;

pub(super) struct BrowserToolProvider {
    pub(super) mgr: BrowserManager,
}

#[async_trait]
impl ToolProvider for BrowserToolProvider {
    fn id(&self) -> &str {
        "astmora-workbench-browser"
    }

    fn tools_for_session(&self, _agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        if !matches!(kind, SessionKind::Main | SessionKind::Fork) {
            return Vec::new();
        }
        vec![browser_control_tool_def()]
    }

    fn hub_tool_scope(&self, name: &str) -> Option<astmora_core::runtime::HubToolScope> {
        use astmora_core::runtime::HubToolScope;
        if name == "browser_control" {
            Some(HubToolScope::FORK_ACTION | HubToolScope::FORK_GENERAL)
        } else {
            None
        }
    }

    fn tool_activation_policy(
        &self,
        name: &str,
        _agent: &AgentConfig,
        _session: &astmora_core::domain::HotSession,
    ) -> Option<astmora_core::runtime::ToolActivationPolicy> {
        if name == "browser_control" {
            Some(astmora_core::runtime::ToolActivationPolicy::DeferredGroup {
                group: "browser",
                network_gated: true,
            })
        } else {
            None
        }
    }

    fn requires_network(&self, name: &str) -> bool {
        name == "browser_control"
    }

    fn referenced_credential_ids(&self, name: &str, arguments: &Value) -> Vec<String> {
        if name != "browser_control" {
            return Vec::new();
        }
        arguments
            .get("credential_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| vec![s.to_owned()])
            .unwrap_or_default()
    }

    fn classify_safety(&self, _name: &str, arguments: &Value) -> ToolSafetyClass {
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("");
        if matches!(
            action,
            "state" | "snapshot" | "inspect" | "logs" | "screenshot" | "wait_for"
        ) {
            ToolSafetyClass::ReadOnlySpeculative
        } else {
            ToolSafetyClass::ExclusiveSerial
        }
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        if name != "browser_control" {
            return None;
        }
        Some(self.exec_browser_control(ctx, arguments).await)
    }
}

impl BrowserToolProvider {
    async fn ensure_leased_tab_active(
        &self,
        mgr: &BrowserManager,
        lease: Option<&BrowserTabLease>,
        tab_id: Option<&str>,
    ) {
        let Some(pinned) = lease
            .and_then(|l| l.target_tab_id.as_deref())
            .or(tab_id)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        if mgr.active_target_id().as_deref() != Some(pinned) {
            let _ = mgr.activate_tab(pinned).await;
        }
    }

    async fn exec_browser_control(&self, ctx: &ToolContext, args: &Value) -> ToolExecutionOutput {
        let active_lease = self.mgr.get_active_lease_for_agent(&ctx.agent.id);
        let mgr = if let Some(ref lease) = active_lease {
            self.mgr.for_agent(Some(&lease.source_profile))
        } else {
            self.mgr.for_agent(Some(&ctx.agent.id))
        };
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let explicit_tab_id = args
            .get("tab_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let leased_tab_id = active_lease
            .as_ref()
            .and_then(|l| l.target_tab_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let tab_id = explicit_tab_id.or(leased_tab_id);

        if let Some(ref lease) = active_lease {
            if lease.mode == BrowserLeaseMode::ReadOnly
                && matches!(
                    action,
                    "open"
                        | "click"
                        | "type"
                        | "fill_credential"
                        | "key"
                        | "scroll"
                        | "navigate"
                        | "switch_tab"
                        | "close_tab"
                        | "eval"
                )
            {
                return ToolExecutionOutput::err(
                    "当前仅拥有该应用标签页的「只读读屏」授权，无法点击或输入；如需操作请让用户在右侧协作面板切换为「允许操作此页」授权。",
                );
            }
        }

        // When Desktop Native WebView bridge is connected for this agent, execute directly against
        // this agent's live native WebView (with real-time visual AI cursor/highlight overlays!).
        if let Some((native_state, native_logs)) = mgr.native_bridge_snapshot() {
            match action {
                "state" => {
                    return ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "agent_id": mgr.agent_id(),
                        "tabs": native_state.get("tabs").cloned().unwrap_or_else(|| json!([])),
                        "active": native_state.get("active").cloned().unwrap_or(Value::Null),
                        "telemetry": native_state.get("telemetry").cloned().unwrap_or_else(|| json!(TelemetrySummary::default())),
                        "control": mgr.current_control(),
                        "policy": { "mode": mgr.current_policy() },
                        "backend": { "mode": "native", "connected": true },
                        "lease": active_lease,
                    }));
                }
                "logs" => {
                    if args.get("clear").and_then(Value::as_bool).unwrap_or(false) {
                        let _ = mgr.exec_on_native_bridge("clear_logs", json!({})).await;
                        return ToolExecutionOutput::ok_json(json!({
                            "console": [],
                            "network": [],
                            "summary": TelemetrySummary::default(),
                        }));
                    }
                    return ToolExecutionOutput::ok_json(native_logs);
                }
                "request_human" => {
                    let reason = args
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("需要人工完成登录、验证码或二次确认");
                    let ctrl =
                        mgr.set_control_mode(ControlMode::HumanRequested, &ctx.agent.id, reason);
                    return ToolExecutionOutput::ok_json(json!({ "ok": true, "control": ctrl }));
                }
                // fb_996e7028b25c: symmetric hand-back entry with initiator safety gate.
                "hand_back_ai" | "resume_agent" => {
                    return hand_back_ai_guarded(&mgr, &ctx.agent.id);
                }
                "open" => {
                    let raw = args
                        .get("url")
                        .or_else(|| args.get("path"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let Some(raw) = raw else {
                        return ToolExecutionOutput::err("open requires `url` or `path`");
                    };
                    let resolved = mgr.resolve_for_chromium(raw);
                    if let Err(e) = mgr.check_agent_write_allowed(Some(&resolved)) {
                        return ToolExecutionOutput::err(e);
                    }
                    let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_open");
                    mgr.emit_agent_opened(resolved.clone(), String::new());
                    if let Some(res) = mgr
                        .exec_on_native_bridge(
                            "open",
                            json!({
                                "url": resolved,
                                "new_tab": args.get("new_tab").and_then(Value::as_bool).unwrap_or(false),
                            }),
                        )
                        .await
                    {
                        return match res {
                            Ok(val) => ToolExecutionOutput::ok_json(val),
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                    }
                }
                "screenshot" => {
                    if let Some(res) = mgr.exec_on_native_bridge("screenshot", json!({})).await {
                        return match res {
                            Ok(val) => {
                                let data_url =
                                    val.get("dataUrl").and_then(Value::as_str).unwrap_or("");
                                let b64 = data_url
                                    .strip_prefix("data:image/png;base64,")
                                    .unwrap_or(data_url)
                                    .to_owned();
                                let mut out = ToolExecutionOutput::ok_json(json!({
                                    "ok": true,
                                    "width": val.get("width").cloned().unwrap_or(json!(0)),
                                    "height": val.get("height").cloned().unwrap_or(json!(0)),
                                    "source": "native_webview",
                                }));
                                if !b64.is_empty() {
                                    out.images.push(ImageAttachment {
                                        mime_type: "image/png".to_owned(),
                                        data_base64: b64,
                                    });
                                }
                                out
                            }
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                    }
                }
                "switch_tab" | "close_tab" => {
                    if let Err(e) = mgr.check_agent_write_allowed(None) {
                        return ToolExecutionOutput::err(e);
                    }
                    if let Some(res) = mgr.exec_on_native_bridge(action, args.clone()).await {
                        return match res {
                            Ok(val) => ToolExecutionOutput::ok_json(val),
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                    }
                }
                "wait_for" => {
                    if let Some(res) = mgr.exec_on_native_bridge("wait_for", args.clone()).await {
                        return match res {
                            Ok(val) => ToolExecutionOutput::ok_json(val),
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                    }
                }
                "snapshot" | "inspect" | "click" | "type" | "key" | "scroll" | "navigate"
                | "eval" => {
                    let is_write = !matches!(action, "snapshot" | "inspect");
                    if is_write {
                        if let Err(e) = mgr.check_agent_write_allowed(None) {
                            return ToolExecutionOutput::err(e);
                        }
                    }
                    let label = match action {
                        "click" => "browser_click",
                        "type" => "browser_type",
                        "key" => "browser_key",
                        "scroll" => "browser_scroll",
                        "navigate" => "browser_navigate",
                        "eval" => "browser_evaluate",
                        _ => "browser_inspect",
                    };
                    let _guard = if is_write {
                        Some(mgr.begin_agent_action(&ctx.agent.id, label))
                    } else {
                        None
                    };
                    if let Some(res) = mgr.exec_on_native_bridge(action, args.clone()).await {
                        return match res {
                            Ok(val) => ToolExecutionOutput::ok_json(val),
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                    }
                }
                _ => {}
            }
        }

        match action {
            "state" => {
                let mut snap = mgr.state_snapshot();
                if let Some(obj) = snap.as_object_mut() {
                    obj.insert(
                        "lease".to_owned(),
                        serde_json::to_value(&active_lease).unwrap_or(Value::Null),
                    );
                }
                ToolExecutionOutput::ok_json(snap)
            }

            "snapshot" => {
                let mut ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "snapshot".to_owned(),
                    label: "读取页面结构".to_owned(),
                    x: None,
                    y: None,
                    rect: None,
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: None,
                    ts_ms: 0,
                });
                let res = mgr.page_snapshot(tab_id).await;
                ev.status = "done".to_owned();
                ev.ts_ms = Utc::now().timestamp_millis();
                mgr.emit_agent_action(ev);
                match res {
                    Ok(snap) => ToolExecutionOutput::ok_json(snap),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "logs" => {
                let clear = args.get("clear").and_then(Value::as_bool).unwrap_or(false);
                ToolExecutionOutput::ok_json(mgr.get_logs(tab_id, clear))
            }

            "inspect" => {
                let x = args.get("x").and_then(Value::as_f64);
                let y = args.get("y").and_then(Value::as_f64);
                let selector = args
                    .get("selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if selector.is_none() && (x.is_none() || y.is_none()) {
                    return ToolExecutionOutput::err(
                        "inspect requires either `selector` or both `x` and `y`",
                    );
                }
                let mut ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "inspect".to_owned(),
                    label: "识别页面元素".to_owned(),
                    x,
                    y,
                    rect: None,
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: None,
                    ts_ms: 0,
                });
                let res = mgr.inspect_element(x, y, selector, tab_id).await;
                ev.status = "done".to_owned();
                ev.ts_ms = Utc::now().timestamp_millis();
                mgr.emit_agent_action(ev);
                match res {
                    Ok(el) => ToolExecutionOutput::ok_json(json!({ "ok": true, "element": el })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "open" => {
                let raw = args
                    .get("url")
                    .or_else(|| args.get("path"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(raw) = raw else {
                    return ToolExecutionOutput::err("open requires `url` or `path`");
                };
                let resolved = mgr.resolve_for_chromium(raw);
                if let Err(e) = mgr.check_agent_write_allowed(Some(&resolved)) {
                    return ToolExecutionOutput::err(e);
                }
                let new_tab = args
                    .get("new_tab")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_open");
                let mut ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "open".to_owned(),
                    label: format!("打开页面 {}", truncate_utf8_chars(&resolved, 36)),
                    x: None,
                    y: None,
                    rect: None,
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: None,
                    ts_ms: 0,
                });
                match mgr.open_url(&resolved, new_tab).await {
                    Ok((tid, final_url)) => {
                        mgr.emit_agent_opened(final_url.clone(), String::new());
                        ev.status = "done".to_owned();
                        ev.ts_ms = Utc::now().timestamp_millis();
                        mgr.emit_agent_action(ev);
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "agent_id": mgr.agent_id(),
                            "tab_id": tid,
                            "url": final_url,
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "click" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_click");
                let selector = args
                    .get("selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let target = if let Some(sel) = selector {
                    match self.resolve_selector_target(&mgr, sel, tab_id).await {
                        Ok(t) => t,
                        Err(e) => return ToolExecutionOutput::err(e),
                    }
                } else {
                    let Some(x) = args.get("x").and_then(Value::as_f64) else {
                        return ToolExecutionOutput::err("click requires `selector` or (`x`, `y`)");
                    };
                    let Some(y) = args.get("y").and_then(Value::as_f64) else {
                        return ToolExecutionOutput::err("click requires `selector` or (`x`, `y`)");
                    };
                    self.probe_point_target(&mgr, x, y, tab_id).await
                };

                let require_gate = active_lease
                    .as_ref()
                    .map(|l| l.require_high_risk_approval)
                    .unwrap_or(false)
                    || mgr.subscriber_count() > 0;
                if require_gate {
                    if let Some(reason) = detect_high_risk_action(&target.risk_probe, selector) {
                        let display_label = format!("点击「{}」", target.label);
                        if let Err(e) = mgr
                            .await_high_risk_approval(
                                &ctx.agent.id,
                                "click",
                                target.x,
                                target.y,
                                target.rect.clone(),
                                display_label,
                                target.label.clone(),
                                &reason,
                            )
                            .await
                        {
                            return ToolExecutionOutput::err(e);
                        }
                    }
                }

                let (x, y) = (target.x, target.y);
                let action_label = format!("点击 {}", target.label);
                let mut ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "click".to_owned(),
                    label: action_label.clone(),
                    x: Some(x),
                    y: Some(y),
                    rect: target.rect.clone(),
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: Some(target.label.clone()),
                    ts_ms: 0,
                });
                self.ensure_leased_tab_active(&mgr, active_lease.as_ref(), tab_id)
                    .await;
                mgr.show_cdp_visual_overlay(x, y, &action_label, true, tab_id)
                    .await;
                let _ = mgr
                    .dispatch_input(&json!({ "type": "pointermove", "x": x, "y": y, "buttons": 0 }))
                    .await;
                if let Err(e) = mgr
                    .dispatch_input(&json!({
                        "type": "pointerdown", "x": x, "y": y,
                        "button": "left", "buttons": 1, "click_count": 1,
                    }))
                    .await
                {
                    return ToolExecutionOutput::err(e);
                }
                if let Err(e) = mgr
                    .dispatch_input(&json!({
                        "type": "pointerup", "x": x, "y": y,
                        "button": "left", "buttons": 0, "click_count": 1,
                    }))
                    .await
                {
                    return ToolExecutionOutput::err(e);
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
                ev.status = "done".to_owned();
                ev.ts_ms = Utc::now().timestamp_millis();
                mgr.emit_agent_action(ev);
                ToolExecutionOutput::ok_json(json!({ "ok": true, "x": x, "y": y }))
            }

            "type" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let cred_id = args
                    .get("credential_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let (text_owned, from_credential) = if let Some(cid) = cred_id {
                    let field = args
                        .get("credential_field")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    match self
                        .resolve_browser_credential_field(&mgr, ctx, cid, field, tab_id)
                        .await
                    {
                        Ok(val) => (val, Some(cid.to_owned())),
                        Err(e) => return ToolExecutionOutput::err(e),
                    }
                } else {
                    let raw = args.get("text").and_then(Value::as_str).unwrap_or("");
                    if raw.is_empty() {
                        return ToolExecutionOutput::err(
                            "type requires non-empty `text` or `credential_id`",
                        );
                    }
                    (raw.to_owned(), None)
                };
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_type");
                self.ensure_leased_tab_active(&mgr, active_lease.as_ref(), tab_id)
                    .await;
                let mut target_xy: Option<(f64, f64)> = None;
                let mut target_rect: Option<ActionRect> = None;
                let mut target_label = if from_credential.is_some() {
                    "输入框".to_owned()
                } else {
                    format!("输入内容（{} 字）", text_owned.chars().count())
                };
                if let Some(sel) = args
                    .get("selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    match self.resolve_selector_target(&mgr, sel, tab_id).await {
                        Ok(t) => {
                            target_xy = Some((t.x, t.y));
                            target_rect = t.rect;
                            target_label = t.label;
                            let _ = mgr
                                .dispatch_input(&json!({
                                    "type": "pointerdown", "x": t.x, "y": t.y,
                                    "button": "left", "buttons": 1, "click_count": 1,
                                }))
                                .await;
                            let _ = mgr
                                .dispatch_input(&json!({
                                    "type": "pointerup", "x": t.x, "y": t.y,
                                    "button": "left", "buttons": 0, "click_count": 1,
                                }))
                                .await;
                        }
                        Err(e) => return ToolExecutionOutput::err(e),
                    }
                }
                let mut ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "type".to_owned(),
                    label: if from_credential.is_some() {
                        format!("在 {} 填充凭证字段", target_label)
                    } else {
                        format!("在 {} 输入文本（{} 字）", target_label, text_owned.chars().count())
                    },
                    x: target_xy.map(|p| p.0),
                    y: target_xy.map(|p| p.1),
                    rect: target_rect,
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: None,
                    ts_ms: 0,
                });
                if args.get("clear").and_then(Value::as_bool).unwrap_or(false) {
                    let _ = mgr
                        .dispatch_input(&json!({ "type": "key", "key": "Control+a" }))
                        .await;
                    let _ = mgr
                        .dispatch_input(&json!({ "type": "key", "key": "backspace" }))
                        .await;
                }
                if let Err(e) = mgr
                    .dispatch_input(&json!({ "type": "type", "text": text_owned }))
                    .await
                {
                    return ToolExecutionOutput::err(e);
                }
                if args.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                    let _ = mgr
                        .dispatch_input(&json!({ "type": "key", "key": "enter" }))
                        .await;
                }
                ev.status = "done".to_owned();
                ev.ts_ms = Utc::now().timestamp_millis();
                mgr.emit_agent_action(ev);
                let mut payload = json!({
                    "ok": true,
                    "typed_chars": text_owned.chars().count(),
                });
                if let Some(cid) = from_credential {
                    payload["credential_id"] = json!(cid);
                    payload["redacted"] = json!(true);
                }
                ToolExecutionOutput::ok_json(payload)
            }

            "fill_credential" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let Some(cid) = args
                    .get("credential_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("fill_credential requires `credential_id`");
                };
                let user_sel = args
                    .get("username_selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let pass_sel = args
                    .get("password_selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if user_sel.is_none() && pass_sel.is_none() {
                    return ToolExecutionOutput::err(
                        "fill_credential requires at least one of `username_selector` or `password_selector`",
                    );
                }
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_fill_credential");
                self.ensure_leased_tab_active(&mgr, active_lease.as_ref(), tab_id)
                    .await;
                let mut ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "fill_credential".to_owned(),
                    label: "零泄露填充已存凭证".to_owned(),
                    x: None,
                    y: None,
                    rect: None,
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: None,
                    ts_ms: 0,
                });
                let mut filled = Vec::new();
                if let Some(sel) = user_sel {
                    let val = match self
                        .resolve_browser_credential_field(&mgr, ctx, cid, Some("username"), tab_id)
                        .await
                    {
                        Ok(v) => v,
                        Err(e) => return ToolExecutionOutput::err(e),
                    };
                    if let Err(e) = self.click_clear_and_type(&mgr, sel, &val, tab_id).await {
                        return ToolExecutionOutput::err(e);
                    }
                    filled.push("username");
                }
                if let Some(sel) = pass_sel {
                    let val = match self
                        .resolve_browser_credential_field(&mgr, ctx, cid, Some("password"), tab_id)
                        .await
                    {
                        Ok(v) => v,
                        Err(e) => return ToolExecutionOutput::err(e),
                    };
                    if let Err(e) = self.click_clear_and_type(&mgr, sel, &val, tab_id).await {
                        return ToolExecutionOutput::err(e);
                    }
                    filled.push("password");
                }
                if let Some(sub_sel) = args
                    .get("submit_selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    match self.resolve_selector_target(&mgr, sub_sel, tab_id).await {
                        Ok(sub_target) => {
                            let require_gate = active_lease
                                .as_ref()
                                .map(|l| l.require_high_risk_approval)
                                .unwrap_or(false)
                                || mgr.subscriber_count() > 0;
                            if require_gate {
                                if let Some(reason) =
                                    detect_high_risk_action(&sub_target.risk_probe, Some(sub_sel))
                                {
                                    let display_label = format!("点击「{}」", sub_target.label);
                                    if let Err(e) = mgr
                                        .await_high_risk_approval(
                                            &ctx.agent.id,
                                            "fill_credential",
                                            sub_target.x,
                                            sub_target.y,
                                            sub_target.rect.clone(),
                                            display_label,
                                            sub_target.label.clone(),
                                            &reason,
                                        )
                                        .await
                                    {
                                        return ToolExecutionOutput::err(e);
                                    }
                                }
                            }
                            let _ = mgr
                                .dispatch_input(&json!({
                                    "type": "pointerdown", "x": sub_target.x, "y": sub_target.y,
                                    "button": "left", "buttons": 1, "click_count": 1,
                                }))
                                .await;
                            let _ = mgr
                                .dispatch_input(&json!({
                                    "type": "pointerup", "x": sub_target.x, "y": sub_target.y,
                                    "button": "left", "buttons": 0, "click_count": 1,
                                }))
                                .await;
                        }
                        Err(e) => return ToolExecutionOutput::err(e),
                    }
                } else if args.get("submit").and_then(Value::as_bool).unwrap_or(false) {
                    let _ = mgr
                        .dispatch_input(&json!({ "type": "key", "key": "enter" }))
                        .await;
                }
                ev.status = "done".to_owned();
                ev.ts_ms = Utc::now().timestamp_millis();
                mgr.emit_agent_action(ev);
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "credential_id": cid,
                    "filled_fields": filled,
                    "redacted": true,
                }))
            }

            "key" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let key = args
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(key) = key else {
                    return ToolExecutionOutput::err("key requires non-empty `key`");
                };
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_key");
                self.ensure_leased_tab_active(&mgr, active_lease.as_ref(), tab_id)
                    .await;
                let mut ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "key".to_owned(),
                    label: format!("按键 {}", key),
                    x: None,
                    y: None,
                    rect: None,
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: None,
                    ts_ms: 0,
                });
                let res = mgr.dispatch_input(&json!({ "type": "key", "key": key })).await;
                ev.status = "done".to_owned();
                ev.ts_ms = Utc::now().timestamp_millis();
                mgr.emit_agent_action(ev);
                match res {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({ "ok": true, "key": key })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "scroll" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let vp = mgr.current_viewport();
                let delta_x = args.get("delta_x").and_then(Value::as_f64).unwrap_or(0.0);
                let delta_y = args.get("delta_y").and_then(Value::as_f64).unwrap_or(420.0);
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_scroll");
                self.ensure_leased_tab_active(&mgr, active_lease.as_ref(), tab_id)
                    .await;
                let dir_label = if delta_y < 0.0 {
                    "向上滚动页面"
                } else if delta_y > 0.0 {
                    "向下滚动页面"
                } else {
                    "横向滚动页面"
                };
                let mut ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "scroll".to_owned(),
                    label: dir_label.to_owned(),
                    x: Some((vp.width as f64) / 2.0),
                    y: Some((vp.height as f64) / 2.0),
                    rect: None,
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: None,
                    ts_ms: 0,
                });
                let res = mgr
                    .dispatch_input(&json!({
                        "type": "scroll",
                        "x": (vp.width as f64) / 2.0,
                        "y": (vp.height as f64) / 2.0,
                        "deltaX": delta_x,
                        "deltaY": delta_y,
                    }))
                    .await;
                ev.status = "done".to_owned();
                ev.ts_ms = Utc::now().timestamp_millis();
                mgr.emit_agent_action(ev);
                match res {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "delta_x": delta_x,
                        "delta_y": delta_y,
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "navigate" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let nav = args
                    .get("nav_action")
                    .and_then(Value::as_str)
                    .unwrap_or("reload");
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_navigate");
                let label = match nav {
                    "back" => "页面后退",
                    "forward" => "页面前进",
                    _ => "刷新页面",
                };
                let mut ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "navigate".to_owned(),
                    label: label.to_owned(),
                    x: None,
                    y: None,
                    rect: None,
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: None,
                    ts_ms: 0,
                });
                let res = mgr.navigate(nav, tab_id).await;
                ev.status = "done".to_owned();
                ev.ts_ms = Utc::now().timestamp_millis();
                mgr.emit_agent_action(ev);
                match res {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({ "ok": true, "nav_action": nav })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "eval" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let expr = args
                    .get("expression")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(expr) = expr else {
                    return ToolExecutionOutput::err("eval requires non-empty `expression`");
                };
                let _guard = mgr.begin_agent_action(&ctx.agent.id, "browser_evaluate");
                match mgr.evaluate_js(expr, tab_id).await {
                    Ok(val) => ToolExecutionOutput::ok_json(json!({ "ok": true, "value": val })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "screenshot" => {
                let mut ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "screenshot".to_owned(),
                    label: "截取页面画面".to_owned(),
                    x: None,
                    y: None,
                    rect: None,
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: None,
                    ts_ms: 0,
                });
                let res = mgr.capture_screenshot_for_tab(tab_id).await;
                ev.status = "done".to_owned();
                ev.ts_ms = Utc::now().timestamp_millis();
                mgr.emit_agent_action(ev);
                match res {
                    Ok(bytes) => {
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        let vp = mgr.current_viewport();
                        let mut out = ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "width": vp.width,
                            "height": vp.height,
                            "bytes": bytes.len(),
                            "source": "cdp",
                        }));
                        out.images.push(ImageAttachment {
                            mime_type: "image/png".to_owned(),
                            data_base64: b64,
                        });
                        out
                    }
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "wait_for" => {
                let selector = args
                    .get("selector")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let text = args
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let url_contains = args
                    .get("url_contains")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if selector.is_none() && text.is_none() && url_contains.is_none() {
                    return ToolExecutionOutput::err(
                        "wait_for requires at least one of `selector`, `text`, or `url_contains`",
                    );
                }
                let timeout_ms = args
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(5000)
                    .clamp(200, 15_000);
                let mut wait_ev = mgr.emit_agent_action(AgentActionEvent {
                    seq: 0,
                    agent_id: normalize_browser_agent_id(Some(&ctx.agent.id)),
                    action: "wait_for".to_owned(),
                    label: "等待页面元素就绪".to_owned(),
                    x: None,
                    y: None,
                    rect: None,
                    risk_level: "normal".to_owned(),
                    status: "running".to_owned(),
                    approval_id: None,
                    target_text: None,
                    ts_ms: 0,
                });
                let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
                let splitter = split_text_pseudo_selector_js();
                let sel_j = serde_json::to_string(&selector.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
                let txt_j = serde_json::to_string(&text.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
                let url_j = serde_json::to_string(&url_contains.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
                let check_js = format!(
                    r#"(() => {{
  const sel = {sel_j}, txt = {txt_j}, u = {url_j};
  const urlOk = !u || location.href.includes(u);
  const txtOk = !txt || (document.body && document.body.innerText && document.body.innerText.includes(txt));
  let selOk = !sel;
  if (sel) {{
    try {{
      {splitter}
      const [base_sel, has_text] = __splitTextPseudo(sel);
      let all = Array.from(document.querySelectorAll(base_sel));
      if (has_text !== null) {{
        // Innermost-visible selection: drop outer wrappers (html/body/div#root) that merely
        // CONTAIN the real target. Prefer the innermost VISIBLE match; if no match is visible,
        // report on the innermost match anyway (hidden) rather than a full-screen container.
        const matched = all.filter(n => n.textContent && n.textContent.includes(has_text));
        const visible = matched.filter(n => {{ const r = n.getBoundingClientRect(); return r.width > 0 && r.height > 0; }});
        const innermostVisible = visible.filter(n => !visible.some(other => other !== n && n.contains(other)));
        const innermostAny = matched.filter(n => !matched.some(other => other !== n && n.contains(other)));
        all = innermostVisible.length ? innermostVisible : (innermostAny.length ? innermostAny : matched);
      }}
      selOk = all.some(n => {{ const r = n.getBoundingClientRect(); return r.width > 0 && r.height > 0; }});
    }} catch (_) {{ selOk = false; }}
  }}
  return {{ matched: urlOk && txtOk && selOk, url: location.href, title: document.title || '' }};
}})()"#
                );
                loop {
                    if let Ok(val) = mgr.evaluate_js(&check_js, tab_id).await {
                        if val.get("matched").and_then(Value::as_bool) == Some(true) {
                            wait_ev.status = "done".to_owned();
                            wait_ev.ts_ms = Utc::now().timestamp_millis();
                            mgr.emit_agent_action(wait_ev);
                            return ToolExecutionOutput::ok_json(json!({
                                "ok": true,
                                "matched": true,
                                "url": val["url"],
                                "title": val["title"],
                            }));
                        }
                    }
                    if tokio::time::Instant::now() >= deadline {
                        wait_ev.status = "done".to_owned();
                        wait_ev.ts_ms = Utc::now().timestamp_millis();
                        mgr.emit_agent_action(wait_ev);
                        return ToolExecutionOutput::err(format!(
                            "wait_for timed out after {timeout_ms}ms"
                        ));
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }

            "switch_tab" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let Some(tid) = tab_id else {
                    return ToolExecutionOutput::err("switch_tab requires `tab_id`");
                };
                match mgr.activate_tab(tid).await {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({ "ok": true, "tab_id": tid })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "close_tab" => {
                if let Err(e) = mgr.check_agent_write_allowed(None) {
                    return ToolExecutionOutput::err(e);
                }
                let Some(tid) = tab_id else {
                    return ToolExecutionOutput::err("close_tab requires `tab_id`");
                };
                match mgr.close_tab(tid).await {
                    Ok(()) => ToolExecutionOutput::ok_json(json!({ "ok": true, "closed": tid })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }

            "request_human" => {
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("需要人工完成登录、验证码或二次确认");
                let ctrl = mgr.set_control_mode(ControlMode::HumanRequested, &ctx.agent.id, reason);
                ToolExecutionOutput::ok_json(json!({ "ok": true, "control": ctrl }))
            }

            // fb_996e7028b25c: AI-initiated hand-back denied when active takeover was user-issued.
            "hand_back_ai" | "resume_agent" => hand_back_ai_guarded(&mgr, &ctx.agent.id),

            other => ToolExecutionOutput::err(format!(
                "unsupported browser_control action `{other}` (use state|snapshot|screenshot|wait_for|inspect|logs|open|click|type|fill_credential|key|scroll|navigate|switch_tab|close_tab|eval|request_human|hand_back_ai)"
            )),
        }
    }

}
