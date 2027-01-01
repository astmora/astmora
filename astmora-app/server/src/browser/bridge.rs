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

impl BrowserManager {
    pub fn hand_back_to_agent_by_user(&self, reason: &str) -> ControlState {
        self.set_control_mode(ControlMode::Agent, "", reason)
    }

    pub fn set_control_mode(&self, mode: ControlMode, owner: &str, reason: &str) -> ControlState {
        let next = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.control = ControlState {
                mode,
                owner: owner.to_owned(),
                reason: reason.to_owned(),
                active_action: None,
                updated_at_ms: Utc::now().timestamp_millis(),
            };
            st.control.clone()
        };
        let _ = self
            .inner
            .stream_tx
            .send(StreamEvent::Control(next.clone()));
        self.push_native_bridge_msg(json!({ "type": "control", "control": next }));
        next
    }

    pub fn set_policy_mode(&self, mode: PolicyMode) -> PolicyMode {
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.policy = mode;
        }
        self.push_native_bridge_msg(json!({ "type": "policy", "policy": { "mode": mode } }));
        mode
    }

    pub fn current_policy(&self) -> PolicyMode {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .policy
    }

    pub fn register_native_bridge(&self, tx: mpsc::UnboundedSender<String>) -> u64 {
        self.inner.touch();
        let id = self.inner.next_bridge_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = guard.take() {
                let mut map = prev.pending.lock().unwrap_or_else(|e| e.into_inner());
                for (_, waiter) in map.drain() {
                    let _ = waiter.send(Err("桌面原生浏览器桥已重连".to_owned()));
                }
            }
            if self.subscriber_count() > 0 {
                let _ = tx.send(json!({ "type": "stream_control", "active": true }).to_string());
            }
            *guard = Some(NativeBridgeState {
                id,
                tx,
                pending: Arc::new(Mutex::new(HashMap::new())),
                state_json: json!({ "tabs": [], "active": null }),
                logs_json: json!({ "console": [], "network": [], "summary": TelemetrySummary::default() }),
            });
        }
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.last_frame = None;
        }
        let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        id
    }

    pub fn unregister_native_bridge(&self, bridge_id: u64) {
        let removed_any = {
            let mut guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.as_ref().is_some_and(|b| b.id == bridge_id) {
                if let Some(removed) = guard.take() {
                    let mut map = removed.pending.lock().unwrap_or_else(|e| e.into_inner());
                    for (_, waiter) in map.drain() {
                        let _ = waiter.send(Err("桌面原生浏览器桥已断开".to_owned()));
                    }
                }
                true
            } else {
                false
            }
        };
        if removed_any {
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = None;
            }
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        }
    }

    pub fn has_native_bridge(&self) -> bool {
        self.inner
            .native_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub fn update_native_bridge_state(&self, bridge_id: u64, msg: Value) {
        let (changed_tabs, telemetry_opt) = {
            let mut guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(bridge) = guard.as_mut().filter(|b| b.id == bridge_id) else {
                return;
            };
            let mut changed = false;
            if let Some(tabs) = msg.get("tabs") {
                let next_state = json!({
                    "tabs": tabs,
                    "active": msg.get("active").cloned().unwrap_or(Value::Null),
                    "telemetry": msg.get("summary").cloned().unwrap_or_else(|| json!(TelemetrySummary::default())),
                });
                if bridge.state_json.get("tabs") != next_state.get("tabs")
                    || bridge.state_json.get("active") != next_state.get("active")
                {
                    changed = true;
                }
                bridge.state_json = next_state;
            }
            if msg.get("console").is_some() || msg.get("network").is_some() {
                bridge.logs_json = json!({
                    "console": msg.get("console").cloned().unwrap_or_else(|| json!([])),
                    "network": msg.get("network").cloned().unwrap_or_else(|| json!([])),
                    "summary": msg.get("summary").cloned().unwrap_or_else(|| json!(TelemetrySummary::default())),
                });
            }
            let tel = msg
                .get("summary")
                .and_then(|v| serde_json::from_value::<TelemetrySummary>(v.clone()).ok());
            (changed, tel)
        };
        if let Some(tel) = telemetry_opt {
            let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(tel));
        }
        if changed_tabs {
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        }
    }

    pub fn update_native_bridge_viewport(
        &self,
        bridge_id: u64,
        width: u32,
        height: u32,
        dpr: f64,
        target: Option<String>,
    ) {
        {
            let guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !guard.as_ref().is_some_and(|b| b.id == bridge_id) {
                return;
            }
        }
        let w = width.clamp(200, 3840);
        let h = height.clamp(160, 2400);
        let max_dpr = self.max_screencast_dpr();
        let scale = if dpr.is_finite() {
            dpr.clamp(1.0, max_dpr)
        } else {
            1.0
        };
        let changed = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev = &st.viewport;
            if prev.width == w
                && prev.height == h
                && (prev.dpr - scale).abs() < 0.01
                && prev.target == target
            {
                None
            } else {
                st.viewport = ViewportState {
                    width: w,
                    height: h,
                    dpr: scale,
                    mobile: false,
                    target,
                };
                Some(st.viewport.clone())
            }
        };
        if let Some(vp) = changed {
            let _ = self.inner.stream_tx.send(StreamEvent::Viewport(vp));
        }
    }

    pub fn publish_native_bridge_frame(&self, bridge_id: u64, bytes: Bytes) {
        if bytes.is_empty() {
            return;
        }
        {
            let guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !guard.as_ref().is_some_and(|b| b.id == bridge_id) {
                return;
            }
        }
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.last_frame = Some(bytes.clone());
        }
        let _ = self.inner.stream_tx.send(StreamEvent::Frame(bytes));
    }

    pub fn resolve_native_bridge_result(
        &self,
        bridge_id: u64,
        req_id: &str,
        ok: bool,
        result: Value,
        error: Option<String>,
    ) {
        let pending = {
            let guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .filter(|b| b.id == bridge_id)
                .map(|b| b.pending.clone())
        };
        let Some(pending) = pending else {
            return;
        };
        let waiter = pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(req_id);
        if let Some(waiter) = waiter {
            if ok {
                let _ = waiter.send(Ok(result));
            } else {
                let _ = waiter.send(Err(
                    error.unwrap_or_else(|| "原生浏览器动作执行失败".to_owned())
                ));
            }
        }
    }

    pub(super) fn push_native_bridge_msg(&self, msg: Value) {
        let tx = {
            let guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.as_ref().map(|b| b.tx.clone())
        };
        if let Some(tx) = tx {
            let _ = tx.send(msg.to_string());
        }
    }

    pub(super) fn native_bridge_snapshot(&self) -> Option<(Value, Value)> {
        let guard = self
            .inner
            .native_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .map(|b| (b.state_json.clone(), b.logs_json.clone()))
    }

    pub(super) async fn exec_on_native_bridge(
        &self,
        action: &str,
        params: Value,
    ) -> Option<Result<Value, String>> {
        let (tx, pending) = {
            let guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let b = guard.as_ref()?;
            (b.tx.clone(), b.pending.clone())
        };
        let req_id = format!(
            "nb_{}",
            self.inner.next_bridge_req.fetch_add(1, Ordering::Relaxed)
        );
        let (resp_tx, resp_rx) = oneshot::channel();
        pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(req_id.clone(), resp_tx);
        let msg = json!({
            "type": "exec",
            "req_id": req_id,
            "action": action,
            "params": params,
        });
        if tx.send(msg.to_string()).is_err() {
            pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            return Some(Err("桌面原生浏览器连接已断开".to_owned()));
        }
        match tokio::time::timeout(Duration::from_secs(15), resp_rx).await {
            Ok(Ok(res)) => Some(res),
            Ok(Err(_)) => Some(Err("桌面原生浏览器动作未返回结果".to_owned())),
            Err(_) => {
                pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Some(Err(format!("桌面原生浏览器执行 `{action}` 超时")))
            }
        }
    }

    /// Shows a smoothly gliding AI pointer cursor, highlight box, action pill, and double click ripple
    /// inside CDP pages so Web users see real-time visual Agent manipulation feedback.
    pub(super) async fn show_cdp_visual_overlay(
        &self,
        x: f64,
        y: f64,
        label: &str,
        ripple: bool,
        tab_id: Option<&str>,
    ) {
        let label_json = serde_json::to_string(label).unwrap_or_else(|_| "\"Agent\"".into());
        let js = format!(
            r#"(() => {{
  try {{
    const accent = '#7c3aed';
    let host = document.getElementById('__astmora_agent_vis');
    if (!host) {{
      host = document.createElement('div');
      host.id = '__astmora_agent_vis';
      Object.assign(host.style, {{ position: 'fixed', inset: '0', zIndex: '2147483645', pointerEvents: 'none', overflow: 'hidden' }});
      document.documentElement.appendChild(host);
    }}
    let layer = document.getElementById('__astmora_agent_layer');
    if (!layer) {{
      layer = document.createElement('div');
      layer.id = '__astmora_agent_layer';
      host.appendChild(layer);
    }}
    layer.innerHTML = '';
    let cursor = document.getElementById('__astmora_ai_cursor');
    if (!cursor) {{
      cursor = document.createElement('div');
      cursor.id = '__astmora_ai_cursor';
      cursor.innerHTML = '<svg width="22" height="22" viewBox="0 0 24 24" fill="none"><path d="M4 3L20 11L12.5 13.2L9.8 20.5L4 3Z" fill="rgb(124,58,237)" stroke="rgb(255,255,255)" stroke-width="1.8" stroke-linejoin="round"/></svg><span style="margin-left:4px;padding:1px 6px;border-radius:9999px;background:#7c3aed;color:#fff;font:600 10px/14px ui-sans-serif,system-ui,sans-serif;box-shadow:0 3px 10px rgba(124,58,237,0.45)">AI</span>';
      Object.assign(cursor.style, {{
        position: 'fixed', left: '0', top: '0', display: 'flex', alignItems: 'center',
        transform: `translate3d(${{Math.max(12, {x} - 40)}}px, ${{Math.max(12, {y} - 24)}}px, 0)`,
        transition: 'transform 260ms cubic-bezier(0.22,1,0.36,1), opacity 240ms ease',
        willChange: 'transform', opacity: '1', filter: 'drop-shadow(0 3px 8px rgba(0,0,0,0.35))',
      }});
      host.appendChild(cursor);
    }}
    cursor.style.opacity = '1';
    requestAnimationFrame(() => {{ cursor.style.transform = `translate3d(${{{x}}}px, ${{{y}}}px, 0)`; }});
    const el = document.elementFromPoint({x}, {y});
    if (el && !el.id?.startsWith('__astmora_')) {{
      const r = el.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) {{
        const box = document.createElement('div');
        Object.assign(box.style, {{
          position: 'fixed', left: r.left + 'px', top: r.top + 'px',
          width: r.width + 'px', height: r.height + 'px',
          border: '2px solid ' + accent, background: 'rgba(124,58,237,0.14)',
          borderRadius: '5px', boxSizing: 'border-box', boxShadow: '0 0 0 3px rgba(124,58,237,0.22)',
        }});
        layer.appendChild(box);
      }}
    }}
    if ({ripple}) {{
      for (const delay of [0, 120]) {{
        const ring = document.createElement('div');
        Object.assign(ring.style, {{
          position: 'fixed', left: ({x} - 16) + 'px', top: ({y} - 16) + 'px',
          width: '32px', height: '32px', borderRadius: '9999px',
          border: '2.5px solid ' + accent, background: 'rgba(124,58,237,0.2)',
          transform: 'scale(0.35)', opacity: '1',
          transition: 'transform 460ms cubic-bezier(0.2,0.8,0.2,1), opacity 460ms ease-out',
        }});
        layer.appendChild(ring);
        setTimeout(() => {{ ring.style.transform = 'scale(2.1)'; ring.style.opacity = '0'; }}, delay + 16);
      }}
    }}
    const pill = document.createElement('div');
    pill.textContent = {label_json};
    Object.assign(pill.style, {{
      position: 'fixed',
      left: Math.max(8, Math.min(window.innerWidth - 220, {x} + 14)) + 'px',
      top: Math.max(8, {y} > 34 ? {y} - 30 : {y} + 22) + 'px',
      background: '#0f172a', color: '#f8fafc', fontSize: '11.5px', fontWeight: '500',
      padding: '3px 10px', borderRadius: '9999px', border: '1px solid ' + accent,
      boxShadow: '0 6px 18px rgba(0,0,0,0.38)', whiteSpace: 'nowrap',
    }});
    layer.appendChild(pill);
    clearTimeout(window.__astmoraVisT);
    window.__astmoraVisT = setTimeout(() => {{
      if (layer) layer.innerHTML = '';
      if (cursor) cursor.style.opacity = '0';
    }}, 2400);
  }} catch (_) {{}}
}})()"#
        );
        let _ = self.evaluate_js(&js, tab_id).await;
    }

    pub async fn switch_backend(
        &self,
        mode: BackendMode,
        cdp_url: Option<&str>,
    ) -> Result<BackendState, String> {
        // Close existing CDP connection first.
        let prev_cdp = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.backend.mode = mode;
            if let Some(url) = cdp_url.map(str::trim).filter(|s| !s.is_empty()) {
                st.backend.cdp_url = url.to_owned();
            } else if mode == BackendMode::External && st.backend.cdp_url.trim().is_empty() {
                st.backend.cdp_url = "http://127.0.0.1:9222".to_owned();
            }
            st.backend.connected = false;
            st.gpu_mode = None;
            st.screencast_session_id = None;
            st.tabs.clear();
            st.active_target_id = None;
            st.last_frame = None;
            st.cdp.take()
        };
        if let Some(c) = prev_cdp {
            c.close();
        }
        if mode == BackendMode::External {
            // Optionally stop managed Chromium when user moves to external Chrome so no idle RAM is wasted.
            let chrome = self.inner.managed_chrome.lock().await.take();
            if let Some(proc) = chrome {
                proc.stop().await;
            }
            // Verify connection immediately so UI gets an instant error if port 9222 isn't open.
            self.ensure_connected().await?;
        }

        let backend = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.backend.clone()
        };
        let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        Ok(backend)
    }

    /// Evaluates JS in the active tab and returns the serialized JSON value.
    pub async fn evaluate_js(
        &self,
        expression: &str,
        tab_id: Option<&str>,
    ) -> Result<Value, String> {
        let (client, sid) = self.active_or_target_session(tab_id).await?;
        let res = client
            .send_cmd(
                Some(&sid),
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                }),
            )
            .await?;
        if let Some(ex) = res.get("exceptionDetails") {
            let desc = ex
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .or_else(|| ex.get("text").and_then(Value::as_str))
                .unwrap_or("JavaScript exception");
            return Err(desc.to_owned());
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Builds a structured accessible DOM snapshot for Agent page understanding.
    pub async fn page_snapshot(&self, tab_id: Option<&str>) -> Result<Value, String> {
        let mut snap = self.evaluate_js(page_snapshot_js(), tab_id).await?;
        let logs = self.get_logs(tab_id, false);
        if let Some(obj) = snap.as_object_mut() {
            obj.insert("telemetry".to_owned(), logs["summary"].clone());
        }
        Ok(snap)
    }

    pub(super) fn session_id_for_target(&self, target_id: &str) -> Result<String, String> {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.tabs
            .iter()
            .find(|t| t.target_id == target_id)
            .and_then(|t| t.session_id.clone())
            .ok_or_else(|| format!("tab session not attached: {target_id}"))
    }

    pub(super) async fn active_or_target_session(
        &self,
        tab_id: Option<&str>,
    ) -> Result<(CdpClient, String), String> {
        let client = self.ensure_connected().await?;
        let target_id = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            tab_id
                .map(ToOwned::to_owned)
                .or_else(|| st.active_target_id.clone())
                .or_else(|| {
                    st.tabs
                        .iter()
                        .rev()
                        .find(|t| !t.url.is_empty() && t.url != "about:blank")
                        .map(|t| t.target_id.clone())
                })
                .or_else(|| st.tabs.first().map(|t| t.target_id.clone()))
        }
        .ok_or_else(|| "当前没有打开的浏览器标签页".to_owned())?;

        let sid = self.attach_target(&client, &target_id).await?;
        Ok((client, sid))
    }

    /// Checks whether an Agent write action is allowed under current `ControlState` and `PolicyMode`.
    pub(super) fn check_agent_write_allowed(&self, target_url_override: Option<&str>) -> Result<(), String> {
        let (control_mode, policy, cdp_url) = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let url = active_tab_ref(&st)
                .map(|t| t.url.clone())
                .unwrap_or_default();
            (st.control.mode, st.policy, url)
        };
        let active_url = if let Some((native_st, _)) = self.native_bridge_snapshot() {
            native_st
                .get("active")
                .and_then(|a| a.get("url"))
                .and_then(Value::as_str)
                .unwrap_or(&cdp_url)
                .to_owned()
        } else {
            cdp_url
        };
        if control_mode == ControlMode::Human {
            return Err(
                "用户当前已接管浏览器，Agent 操作已暂停；请等待用户点击「交还 Agent」。".to_owned(),
            );
        }
        match policy {
            PolicyMode::ReadOnly => {
                return Err(
                    "浏览器当前处于「全局只读」策略，仅允许查看状态/快照/日志/拾取元素。"
                        .to_owned(),
                );
            }
            PolicyMode::LocalOnly => {
                let url = target_url_override.unwrap_or(&active_url);
                if !url.is_empty() && !is_local_or_lan_url(url) {
                    return Err(format!(
                        "浏览器当前处于「仅本地可写」策略，不允许对公网页面（{url}）执行写入/点击操作。"
                    ));
                }
            }
            PolicyMode::Auto => {}
        }
        Ok(())
    }

    pub(super) fn begin_agent_action(&self, agent_id: &str, action_name: &str) -> AgentActionGuard {
        let next = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.control.owner = agent_id.to_owned();
            st.control.active_action = Some(action_name.to_owned());
            st.control.updated_at_ms = Utc::now().timestamp_millis();
            st.control.clone()
        };
        let _ = self
            .inner
            .stream_tx
            .send(StreamEvent::Control(next.clone()));
        self.push_native_bridge_msg(json!({ "type": "control", "control": next }));
        AgentActionGuard { mgr: self.clone() }
    }

    pub fn active_target_id(&self) -> Option<String> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_target_id
            .clone()
    }

    pub fn grant_tab_lease(
        &self,
        grantee_agent_id: &str,
        source_profile: Option<&str>,
        target_tab_id: Option<String>,
        mode: BrowserLeaseMode,
        ttl_secs: u64,
        require_high_risk_approval: bool,
        tab_title: String,
        tab_url: String,
    ) -> Result<BrowserTabLease, String> {
        let raw_grantee = grantee_agent_id.trim();
        if raw_grantee.is_empty() {
            return Err("grantee_agent_id cannot be empty".to_owned());
        }
        let normalized_grantee = normalize_browser_agent_id(Some(raw_grantee));
        let normalized_source = normalize_browser_agent_id(source_profile);
        let clamped_ttl = ttl_secs.clamp(60, 3600);
        let now_ms = Utc::now().timestamp_millis();
        let expires_at_ms = now_ms + (clamped_ttl as i64) * 1000;
        let cleaned_tab_id = target_tab_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        let lease = BrowserTabLease {
            lease_id: format!("lease-{}", uuid::Uuid::new_v4().simple()),
            grantee_agent_id: normalized_grantee.clone(),
            source_profile: normalized_source.clone(),
            target_tab_id: cleaned_tab_id,
            mode,
            require_high_risk_approval,
            created_at_ms: now_ms,
            expires_at_ms,
            tab_title,
            tab_url,
        };

        {
            let mut leases = self.pool.leases.lock().unwrap_or_else(|e| e.into_inner());
            leases.retain(|_, item| item.expires_at_ms > now_ms);
            leases.insert(normalized_grantee, lease.clone());
        }

        let source_mgr = self.for_agent(Some(&normalized_source));
        let _ = source_mgr.inner.stream_tx.send(StreamEvent::Resync);
        Ok(lease)
    }

    pub fn get_active_lease_for_agent(&self, grantee_agent_id: &str) -> Option<BrowserTabLease> {
        let normalized = normalize_browser_agent_id(Some(grantee_agent_id));
        let now_ms = Utc::now().timestamp_millis();
        let mut leases = self.pool.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases.retain(|_, item| item.expires_at_ms > now_ms);
        leases.get(&normalized).cloned()
    }

    pub fn list_leases(
        &self,
        source_profile: Option<&str>,
        grantee_agent_id: Option<&str>,
    ) -> Vec<BrowserTabLease> {
        let source_filter = source_profile
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| normalize_browser_agent_id(Some(s)));
        let grantee_filter = grantee_agent_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| normalize_browser_agent_id(Some(s)));
        let now_ms = Utc::now().timestamp_millis();
        let mut leases = self.pool.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases.retain(|_, item| item.expires_at_ms > now_ms);
        let mut items: Vec<BrowserTabLease> = leases
            .values()
            .filter(|item| {
                source_filter
                    .as_ref()
                    .map(|f| &item.source_profile == f)
                    .unwrap_or(true)
                    && grantee_filter
                        .as_ref()
                        .map(|f| &item.grantee_agent_id == f)
                        .unwrap_or(true)
            })
            .cloned()
            .collect();
        items.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
        items
    }

    pub fn revoke_lease(&self, id_or_agent: &str) -> Option<BrowserTabLease> {
        let trimmed = id_or_agent.trim();
        if trimmed.is_empty() {
            return None;
        }
        let normalized = normalize_browser_agent_id(Some(trimmed));
        let removed = {
            let mut leases = self.pool.leases.lock().unwrap_or_else(|e| e.into_inner());
            let key = leases
                .iter()
                .find(|(_, l)| l.lease_id == trimmed || l.grantee_agent_id == normalized)
                .map(|(k, _)| k.clone());
            key.and_then(|k| leases.remove(&k))
        }?;

        let rejected_entries: Vec<PendingApprovalEntry> = {
            let mut pending = self
                .pool
                .pending_approvals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let matching_ids: Vec<String> = pending
                .iter()
                .filter(|(_, entry)| entry.event.agent_id == removed.grantee_agent_id)
                .map(|(id, _)| id.clone())
                .collect();
            matching_ids
                .into_iter()
                .filter_map(|id| pending.remove(&id))
                .collect()
        };
        for entry in rejected_entries {
            let mut ev = entry.event;
            ev.status = "rejected".to_owned();
            ev.ts_ms = Utc::now().timestamp_millis();
            let _ = entry.tx.send(false);
            let target_mgr = self.for_agent(Some(&entry.profile_agent_id));
            target_mgr.emit_agent_action(ev);
        }

        let source_mgr = self.for_agent(Some(&removed.source_profile));
        let _ = source_mgr.inner.stream_tx.send(StreamEvent::Resync);
        Some(removed)
    }

    pub fn pending_approvals_for_profile(&self) -> Vec<AgentActionEvent> {
        let approvals = self
            .pool
            .pending_approvals
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<AgentActionEvent> = approvals
            .values()
            .filter(|entry| entry.profile_agent_id == self.inner.agent_id)
            .map(|entry| entry.event.clone())
            .collect();
        items.sort_by_key(|ev| ev.seq);
        items
    }

    pub fn emit_agent_action(&self, mut ev: AgentActionEvent) -> AgentActionEvent {
        if ev.seq == 0 {
            ev.seq = self.pool.action_seq.fetch_add(1, Ordering::Relaxed);
        }
        if ev.ts_ms == 0 {
            ev.ts_ms = Utc::now().timestamp_millis();
        }
        let _ = self
            .inner
            .stream_tx
            .send(StreamEvent::AgentAction(ev.clone()));
        ev
    }

    pub fn resolve_approval(
        &self,
        approval_id: &str,
        approved: bool,
    ) -> Result<AgentActionEvent, String> {
        let entry = {
            let mut pending = self
                .pool
                .pending_approvals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.remove(approval_id.trim())
        }
        .ok_or_else(|| format!("approval request not found or already resolved: {approval_id}"))?;

        let mut ev = entry.event;
        ev.status = if approved { "approved" } else { "rejected" }.to_owned();
        ev.ts_ms = Utc::now().timestamp_millis();
        let _ = entry.tx.send(approved);
        let profile_mgr = self.for_agent(Some(&entry.profile_agent_id));
        Ok(profile_mgr.emit_agent_action(ev))
    }

    pub(super) async fn await_high_risk_approval(
        &self,
        agent_id: &str,
        action: &str,
        x: f64,
        y: f64,
        rect: Option<ActionRect>,
        label: String,
        target_text: String,
        reason: &str,
    ) -> Result<(), String> {
        let approval_id = format!("ap-{}", uuid::Uuid::new_v4().simple());
        let (tx, rx) = oneshot::channel::<bool>();

        let prev_control = self.current_control();
        let _ = self.set_control_mode(
            ControlMode::HumanRequested,
            agent_id,
            &format!("高危操作确认（{reason}）：{label}"),
        );

        let event = AgentActionEvent {
            seq: self.pool.action_seq.fetch_add(1, Ordering::Relaxed),
            agent_id: normalize_browser_agent_id(Some(agent_id)),
            action: action.to_owned(),
            label: label.clone(),
            x: Some(x),
            y: Some(y),
            rect,
            risk_level: "high".to_owned(),
            status: "awaiting_approval".to_owned(),
            approval_id: Some(approval_id.clone()),
            target_text: Some(target_text),
            ts_ms: Utc::now().timestamp_millis(),
        };

        {
            let mut pending = self
                .pool
                .pending_approvals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.insert(
                approval_id.clone(),
                PendingApprovalEntry {
                    event: event.clone(),
                    profile_agent_id: self.inner.agent_id.clone(),
                    tx,
                },
            );
        }

        self.emit_agent_action(event.clone());

        struct ApprovalCleanupGuard {
            mgr: BrowserManager,
            approval_id: String,
            restore_mode: ControlMode,
        }

        impl Drop for ApprovalCleanupGuard {
            fn drop(&mut self) {
                {
                    let mut pending = self
                        .mgr
                        .pool
                        .pending_approvals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    pending.remove(&self.approval_id);
                }
                if self.mgr.current_control().mode == ControlMode::HumanRequested {
                    let target_mode = match self.restore_mode {
                        ControlMode::Human => ControlMode::Human,
                        _ => ControlMode::Agent,
                    };
                    let _ = self.mgr.set_control_mode(target_mode, "", "");
                }
            }
        }

        let _cleanup = ApprovalCleanupGuard {
            mgr: self.clone(),
            approval_id: approval_id.clone(),
            restore_mode: prev_control.mode,
        };

        match tokio::time::timeout(Duration::from_secs(60), rx).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(format!("用户拒绝了高危操作（{reason}）：{label}")),
            _ => {
                let mut timed_out = event;
                timed_out.status = "rejected".to_owned();
                timed_out.ts_ms = Utc::now().timestamp_millis();
                self.emit_agent_action(timed_out);
                Err(format!(
                    "高危操作（{reason}）等待人工确认超时（60秒），已自动取消"
                ))
            }
        }
    }

    pub async fn capture_page_context(
        &self,
        tab_id: Option<&str>,
        include_screenshot: bool,
    ) -> Result<Value, String> {
        let extract_js = r#"(() => {
  const title = (document.title || '').trim();
  const url = location.href || '';
  let selection = '';
  try {
    selection = (window.getSelection && window.getSelection().toString()) || '';
  } catch (_) {}
  let rawText = '';
  try {
    rawText = (document.body && (document.body.innerText || document.body.textContent)) || '';
  } catch (_) {}
  const normalized = rawText.replace(/\r\n/g, '\n').replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim();
  return { title, url, selection: selection.trim(), text: normalized };
})()"#;

        let extracted = self.evaluate_js(extract_js, tab_id).await?;
        let url = extracted
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let title = extracted
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let selection = truncate_utf8_chars(
            extracted
                .get("selection")
                .and_then(Value::as_str)
                .unwrap_or(""),
            1000,
        );
        let text = truncate_utf8_chars(
            extracted.get("text").and_then(Value::as_str).unwrap_or(""),
            8000,
        );

        let snapshot = self.page_snapshot(tab_id).await.ok();
        let logs = self.get_logs(tab_id, false);
        let console_errors: Vec<Value> = logs
            .get("console")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|entry| {
                        let lvl = entry
                            .get("level")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        lvl == "error" || lvl == "warning" || lvl == "warn"
                    })
                    .rev()
                    .take(15)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let network_failures: Vec<Value> = logs
            .get("network")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|entry| entry.get("failed").and_then(Value::as_bool) == Some(true))
                    .rev()
                    .take(15)
                    .map(|entry| {
                        let mut cloned = entry.clone();
                        if let Some(obj) = cloned.as_object_mut() {
                            if let Some(raw_u) = obj.get("url").and_then(Value::as_str) {
                                obj.insert(
                                    "url".to_owned(),
                                    Value::String(redact_url_query_secrets(raw_u)),
                                );
                            }
                        }
                        cloned
                    })
                    .collect()
            })
            .unwrap_or_default();

        let telemetry = logs
            .get("summary")
            .cloned()
            .unwrap_or_else(|| json!(TelemetrySummary::default()));

        let screenshot = if include_screenshot {
            let bytes_res = self.capture_screenshot_for_tab(tab_id).await;
            let bytes_opt = match bytes_res {
                Ok(b) => Some(b),
                Err(_) => self.last_frame(),
            };
            bytes_opt.map(|bytes| {
                json!({
                    "mime_type": "image/png",
                    "data_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
                })
            })
        } else {
            None
        };

        Ok(json!({
            "ok": true,
            "agent_id": self.inner.agent_id,
            "tab_id": tab_id,
            "url": redact_url_query_secrets(&url),
            "title": title,
            "selection": selection,
            "text": text,
            "snapshot": snapshot,
            "console_errors": console_errors,
            "network_failures": network_failures,
            "telemetry": telemetry,
            "screenshot": screenshot,
        }))
    }

}
