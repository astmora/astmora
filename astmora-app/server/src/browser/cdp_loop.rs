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
    pub async fn ensure_connected(&self) -> Result<CdpClient, String> {
        self.inner.touch();
        self.ensure_reaper_started();
        {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(client) = st.cdp.as_ref() {
                if client.is_alive() {
                    return Ok(client.clone());
                }
            }
        }

        let _guard = self.inner.connect_lock.lock().await;

        // Re-check after acquiring lock.
        {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(client) = st.cdp.as_ref() {
                if client.is_alive() {
                    return Ok(client.clone());
                }
            }
        }

        let (mode, external_url) = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.backend.mode, st.backend.cdp_url.clone())
        };

        let (cdp_http_url, ws_url, managed_gpu_mode) = match mode {
            BackendMode::Managed => {
                // Enforce LRU instance cap before acquiring this slot's managed_chrome lock to avoid cross-slot lock ordering hazards.
                let needs_eviction_check = match self.inner.managed_chrome.lock().await.as_mut() {
                    Some(c) => c.child.try_wait().ok().flatten().is_some(),
                    None => true,
                };
                if needs_eviction_check {
                    self.evict_lru_chrome_if_needed().await;
                }
                let mut chrome_guard = self.inner.managed_chrome.lock().await;
                let needs_spawn = match chrome_guard.as_mut() {
                    Some(c) => c.child.try_wait().ok().flatten().is_some(),
                    None => true,
                };
                if needs_spawn {
                    if let Some(old) = chrome_guard.take() {
                        old.stop().await;
                    }
                    let launched = ManagedChrome::launch(&self.inner.profile_dir).await?;
                    *chrome_guard = Some(launched);
                }
                let c = chrome_guard.as_ref().unwrap();
                (c.cdp_http_url.clone(), c.ws_url.clone(), Some(c.gpu_mode.as_str()))
            }
            BackendMode::External => {
                let raw = if external_url.trim().is_empty() {
                    "http://127.0.0.1:9222"
                } else {
                    external_url.as_str()
                };
                let (ext_http, ext_ws) = resolve_cdp_ws_url(raw).await?;
                (ext_http, ext_ws, None)
            }
        };

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let mgr_for_disconnect = self.clone();
        let on_disconnect: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let mut st = mgr_for_disconnect
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.backend.connected = false;
            st.gpu_mode = None;
            st.screencast_session_id = None;
            st.cdp = None;
            let _ = mgr_for_disconnect
                .inner
                .stream_tx
                .send(StreamEvent::Error("浏览器 CDP 连接已断开".to_owned()));
        });

        let client = CdpClient::connect(&ws_url, event_tx, on_disconnect).await?;

        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.cdp = Some(client.clone());
            st.backend.cdp_url = cdp_http_url;
            st.backend.connected = true;
            st.gpu_mode = managed_gpu_mode;
            st.tabs.clear();
            st.active_target_id = None;
            st.screencast_session_id = None;
            st.last_frame = None;
        }

        // Spawn CDP event dispatcher loop (via sync helper to keep `ensure_connected`'s future non-cyclic).
        self.spawn_event_loop(event_rx);

        // Discover existing tabs and enable real-time target tracking (captures `target="_blank"` popups!).
        let _ = client
            .send_cmd(
                None,
                "Target.setDiscoverTargets",
                json!({ "discover": true }),
            )
            .await;

        if let Ok(targets_val) = client.send_cmd(None, "Target.getTargets", json!({})).await {
            if let Some(infos) = targets_val.get("targetInfos").and_then(Value::as_array) {
                let mut page_targets = Vec::new();
                for info in infos {
                    if !is_user_page_target(info) {
                        continue;
                    }
                    let tid = info
                        .get("targetId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let url = info
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let title = info
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    if !tid.is_empty() {
                        page_targets.push((tid, url, title));
                    }
                }
                {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    for (tid, url, title) in &page_targets {
                        if !st.tabs.iter().any(|t| t.target_id == *tid) {
                            st.tabs
                                .push(TabState::new(tid.clone(), url.clone(), title.clone()));
                        }
                    }
                    if st.active_target_id.is_none() {
                        st.active_target_id = st
                            .tabs
                            .iter()
                            .find(|t| !t.url.is_empty() && t.url != "about:blank")
                            .or_else(|| st.tabs.first())
                            .map(|t| t.target_id.clone());
                    }
                }
                for (tid, _, _) in page_targets {
                    let _ = self.attach_target(&client, &tid).await;
                }
            }
        }

        Ok(client)
    }

    pub(super) async fn attach_target(&self, client: &CdpClient, target_id: &str) -> Result<String, String> {
        {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = st
                .tabs
                .iter()
                .find(|t| t.target_id == target_id)
                .and_then(|t| t.session_id.clone())
            {
                return Ok(existing);
            }
        }

        let res = client
            .send_cmd(
                None,
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await?;
        let sid = res
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| "Target.attachToTarget missing sessionId".to_owned())?
            .to_owned();

        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tab) = st.tabs.iter_mut().find(|t| t.target_id == target_id) {
                tab.session_id = Some(sid.clone());
            } else {
                let mut tab = TabState::new(target_id.to_owned(), String::new(), String::new());
                tab.session_id = Some(sid.clone());
                st.tabs.push(tab);
            }
        }

        // Enable essential CDP domains on this tab session.
        let _ = client.send_cmd(Some(&sid), "Page.enable", json!({})).await;
        let _ = client
            .send_cmd(Some(&sid), "Runtime.enable", json!({}))
            .await;
        let _ = client
            .send_cmd(Some(&sid), "Network.enable", json!({}))
            .await;

        Ok(sid)
    }

    pub(super) fn spawn_event_loop(&self, mut rx: mpsc::UnboundedReceiver<CdpEvent>) {
        let mgr = self.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                mgr.handle_cdp_event(ev);
            }
        });
    }

    pub(super) fn handle_cdp_event(&self, ev: CdpEvent) {
        match ev.method.as_str() {
            "Page.screencastFrame" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let frame_sid = ev.params.get("sessionId").and_then(Value::as_i64);
                let data_b64 = ev.params.get("data").and_then(Value::as_str);

                // ACK Chromium with lightweight network-paced backpressure so fast links run at full
                // framerate while congested remote WAN/Mesh links don't flood queued frames ahead of input.
                let (client_opt, is_active, vp) = {
                    let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let active_matches =
                        active_tab_ref(&st).and_then(|t| t.session_id.as_deref()) == Some(sid);
                    (st.cdp.clone(), active_matches, st.viewport.clone())
                };
                if let (Some(client), Some(ack_id)) = (client_opt, frame_sid) {
                    let ack_delay_ms = if is_active {
                        self.screencast_ack_delay_ms()
                    } else {
                        0
                    };
                    if ack_delay_ms == 0 {
                        let _ = client.send_fire_and_forget(
                            Some(sid),
                            "Page.screencastFrameAck",
                            json!({ "sessionId": ack_id }),
                        );
                    } else {
                        let sid_owned = sid.to_owned();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(ack_delay_ms)).await;
                            let _ = client.send_fire_and_forget(
                                Some(&sid_owned),
                                "Page.screencastFrameAck",
                                json!({ "sessionId": ack_id }),
                            );
                        });
                    }
                }
                if !is_active {
                    return;
                }
                if let Some(b64) = data_b64 {
                    if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64) {
                        let img_dims = extract_encoded_image_dimensions(&raw);
                        if !is_screencast_frame_aligned(
                            ev.params.get("metadata"),
                            img_dims,
                            &vp,
                        ) {
                            return;
                        }
                        let bytes = Bytes::from(raw);
                        {
                            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                            st.last_frame = Some(bytes.clone());
                        }
                        let seq_now = self.inner.frame_seq.fetch_add(1, Ordering::AcqRel) + 1;
                        let _ = self.inner.stream_tx.send(StreamEvent::Frame(bytes));

                        // In default lossless PNG stream mode every frame is already crisp, so never
                        // run concurrent Page.captureScreenshot (which causes compositor viewport wobble).
                        // In JPEG stream mode (remote host / mobile pref) settle to a crisp frame after 350ms idle.
                        if matches!(self.effective_screencast_format(), ScreencastFormat::Jpeg { .. }) {
                            let ticket = self.inner.crisp_seq.fetch_add(1, Ordering::Relaxed) + 1;
                            let mgr_crisp = self.clone();
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_millis(350)).await;
                                if mgr_crisp.inner.crisp_seq.load(Ordering::Relaxed) == ticket
                                    && mgr_crisp.subscriber_count() > 0
                                    && mgr_crisp.inner.frame_seq.load(Ordering::Acquire) == seq_now
                                {
                                    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
                                    let last_input =
                                        mgr_crisp.inner.last_input_ms.load(Ordering::Acquire);
                                    if now_ms.saturating_sub(last_input) >= 350 {
                                        let _ = mgr_crisp
                                            .capture_screenshot_internal(
                                                true,
                                                Some((seq_now, last_input)),
                                                None,
                                            )
                                            .await;
                                    }
                                }
                            });
                        }
                    }
                }
            }

            "Target.targetCreated" => {
                let Some(info) = ev.params.get("targetInfo") else {
                    return;
                };
                if !is_user_page_target(info) {
                    return;
                }
                let tid = info
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if tid.is_empty() {
                    return;
                }
                let url = info
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let title = info
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let has_opener = info
                    .get("openerId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());

                let (client_opt, should_auto_activate) = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if !st.tabs.iter().any(|t| t.target_id == tid) {
                        st.tabs.push(TabState::new(tid.clone(), url, title));
                    }
                    // When user/page clicks a `target="_blank"` link (e.g. `hao123` on Baidu),
                    // `openerId` is populated — auto-focus the new tab so it opens seamlessly!
                    (st.cdp.clone(), has_opener)
                };

                if let Some(client) = client_opt {
                    let mgr = self.clone();
                    tokio::spawn(async move {
                        if mgr.attach_target(&client, &tid).await.is_ok() {
                            if should_auto_activate {
                                let _ = mgr.activate_tab(&tid).await;
                            } else {
                                let _ = mgr.inner.stream_tx.send(StreamEvent::Resync);
                            }
                        }
                    });
                }
            }

            "Target.targetInfoChanged" => {
                let Some(info) = ev.params.get("targetInfo") else {
                    return;
                };
                let tid = info.get("targetId").and_then(Value::as_str).unwrap_or("");
                if tid.is_empty() {
                    return;
                }
                let url = info.get("url").and_then(Value::as_str).unwrap_or("");
                let title = info.get("title").and_then(Value::as_str).unwrap_or("");
                let mut changed = false;
                {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(tab) = st.tabs.iter_mut().find(|t| t.target_id == tid) {
                        if !url.is_empty() && tab.url != url {
                            tab.url = url.to_owned();
                            changed = true;
                        }
                        if !title.is_empty() && tab.title != title {
                            tab.title = title.to_owned();
                            changed = true;
                        }
                    }
                }
                if changed {
                    let _ = self.inner.stream_tx.send(StreamEvent::Resync);
                }
            }

            "Target.targetDestroyed" => {
                let tid = ev
                    .params
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if tid.is_empty() {
                    return;
                }
                let next_active = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.tabs.retain(|t| t.target_id != tid);
                    if st.active_target_id.as_deref() == Some(tid) {
                        let fallback = st
                            .tabs
                            .iter()
                            .rev()
                            .find(|t| !t.url.is_empty() && t.url != "about:blank")
                            .or_else(|| st.tabs.last())
                            .map(|t| t.target_id.clone());
                        st.active_target_id = fallback.clone();
                        fallback
                    } else {
                        None
                    }
                };
                if let Some(next_tid) = next_active {
                    let mgr = self.clone();
                    tokio::spawn(async move {
                        let _ = mgr.activate_tab(&next_tid).await;
                    });
                } else {
                    let _ = self.inner.stream_tx.send(StreamEvent::Resync);
                }
            }

            "Page.frameNavigated" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let Some(frame) = ev.params.get("frame") else {
                    return;
                };
                // Ignore child iframes for tab URL.
                if frame
                    .get("parentId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    return;
                }
                let url = frame.get("url").and_then(Value::as_str).unwrap_or("");
                if url.is_empty() {
                    return;
                }
                let mut changed = false;
                {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        if tab.url != url {
                            tab.url = url.to_owned();
                            changed = true;
                        }
                    }
                }
                if changed {
                    let _ = self.inner.stream_tx.send(StreamEvent::Resync);
                }
            }

            "Page.navigatedWithinDocument" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let url = ev.params.get("url").and_then(Value::as_str).unwrap_or("");
                if url.is_empty() {
                    return;
                }
                let mut changed = false;
                {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        if tab.url != url {
                            tab.url = url.to_owned();
                            changed = true;
                        }
                    }
                }
                if changed {
                    let _ = self.inner.stream_tx.send(StreamEvent::Resync);
                }
            }

            "Page.loadEventFired" => {
                let Some(sid) = ev.session_id.clone() else {
                    return;
                };
                let mgr = self.clone();
                let seq_before = self.inner.frame_seq.load(Ordering::Acquire);
                let input_before = self.inner.last_input_ms.load(Ordering::Acquire);
                tokio::spawn(async move {
                    mgr.refresh_tab_title(&sid).await;
                    let _ = mgr.inner.stream_tx.send(StreamEvent::Resync);
                    if mgr.subscriber_count() > 0
                        && (mgr.last_frame().is_none()
                            || mgr.inner.frame_seq.load(Ordering::Acquire) == seq_before)
                    {
                        let _ = mgr
                            .capture_screenshot_internal(true, Some((seq_before, input_before)), None)
                            .await;
                    }
                });
            }

            "Runtime.consoleAPICalled" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let raw_type = ev
                    .params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("log");
                let level = match raw_type {
                    "warning" => "warning",
                    "error" | "assert" => "error",
                    "info" => "info",
                    "debug" => "debug",
                    _ => "log",
                };
                let args = ev
                    .params
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .map(format_remote_object)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                let (url, line) = ev
                    .params
                    .get("stackTrace")
                    .and_then(|st| st.get("callFrames"))
                    .and_then(Value::as_array)
                    .and_then(|frames| frames.first())
                    .map(|f| {
                        (
                            f.get("url")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            f.get("lineNumber").and_then(Value::as_i64).map(|l| l + 1),
                        )
                    })
                    .unwrap_or_default();

                let entry = ConsoleLogEntry {
                    ts_ms: Utc::now().timestamp_millis(),
                    level: level.to_owned(),
                    text: args.chars().take(1000).collect(),
                    source: "console".to_owned(),
                    url,
                    line,
                };
                let maybe_summary = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let is_active =
                        active_tab_ref(&st).and_then(|t| t.session_id.as_deref()) == Some(sid);
                    let mut summary = None;
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        tab.push_console(entry);
                        if is_active {
                            summary = Some(tab.telemetry());
                        }
                    }
                    summary
                };
                if let Some(summary) = maybe_summary {
                    let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(summary));
                }
            }

            "Runtime.exceptionThrown" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let details = ev.params.get("exceptionDetails");
                let text = details
                    .and_then(|d| {
                        d.get("exception")
                            .and_then(|ex| ex.get("description").and_then(Value::as_str))
                            .or_else(|| d.get("text").and_then(Value::as_str))
                    })
                    .unwrap_or("Uncaught exception")
                    .to_owned();
                let url = details
                    .and_then(|d| d.get("url").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_owned();
                let line = details
                    .and_then(|d| d.get("lineNumber").and_then(Value::as_i64))
                    .map(|l| l + 1);

                let entry = ConsoleLogEntry {
                    ts_ms: Utc::now().timestamp_millis(),
                    level: "exception".to_owned(),
                    text: text.chars().take(1000).collect(),
                    source: "exception".to_owned(),
                    url,
                    line,
                };
                let maybe_summary = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let is_active =
                        active_tab_ref(&st).and_then(|t| t.session_id.as_deref()) == Some(sid);
                    let mut summary = None;
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        tab.push_console(entry);
                        if is_active {
                            summary = Some(tab.telemetry());
                        }
                    }
                    summary
                };
                if let Some(summary) = maybe_summary {
                    let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(summary));
                }
            }

            "Network.requestWillBeSent" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let req_id = ev
                    .params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let method = ev
                    .params
                    .get("request")
                    .and_then(|r| r.get("method"))
                    .and_then(Value::as_str)
                    .unwrap_or("GET")
                    .to_owned();
                let url = ev
                    .params
                    .get("request")
                    .and_then(|r| r.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let resource_type = ev
                    .params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("Other")
                    .to_owned();
                if req_id.is_empty() || url.starts_with("data:") {
                    return;
                }
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(tab) = st
                    .tabs
                    .iter_mut()
                    .find(|t| t.session_id.as_deref() == Some(sid))
                {
                    if tab.pending_requests.len() > 400 {
                        tab.pending_requests.clear();
                    }
                    tab.pending_requests.insert(
                        req_id,
                        PendingReq {
                            ts_ms: Utc::now().timestamp_millis(),
                            method,
                            url,
                            resource_type,
                        },
                    );
                }
            }

            "Network.responseReceived" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                let req_id = ev
                    .params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let Some(resp) = ev.params.get("response") else {
                    return;
                };
                let status = resp.get("status").and_then(Value::as_u64).map(|s| s as u16);
                let status_text = resp
                    .get("statusText")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let resp_url = resp
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let resource_type = ev
                    .params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("Other")
                    .to_owned();
                if resp_url.starts_with("data:") {
                    return;
                }
                let now_ms = Utc::now().timestamp_millis();
                let failed = status.is_some_and(|s| s >= 400);

                let maybe_summary = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let is_active =
                        active_tab_ref(&st).and_then(|t| t.session_id.as_deref()) == Some(sid);
                    let mut summary = None;
                    let last_push = st.last_telemetry_push_ms;
                    let mut should_update_push = false;
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        let pending = tab.pending_requests.remove(&req_id);
                        let (ts_ms, method, url, rtype) = match pending {
                            Some(p) => (p.ts_ms, p.method, p.url, p.resource_type),
                            None => (now_ms, "GET".to_owned(), resp_url, resource_type),
                        };
                        let duration_ms = Some((now_ms - ts_ms).max(0));
                        tab.push_network(NetworkLogEntry {
                            request_id: req_id,
                            ts_ms,
                            method,
                            url,
                            resource_type: rtype,
                            status,
                            status_text,
                            duration_ms,
                            failed,
                            error_text: String::new(),
                        });
                        if is_active && (failed || now_ms - last_push >= 350) {
                            should_update_push = true;
                            summary = Some(tab.telemetry());
                        }
                    }
                    if should_update_push {
                        st.last_telemetry_push_ms = now_ms;
                    }
                    summary
                };
                if let Some(summary) = maybe_summary {
                    let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(summary));
                }
            }

            "Network.loadingFailed" => {
                let Some(sid) = ev.session_id.as_deref() else {
                    return;
                };
                if ev
                    .params
                    .get("canceled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    return;
                }
                let req_id = ev
                    .params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let error_text = ev
                    .params
                    .get("errorText")
                    .and_then(Value::as_str)
                    .unwrap_or("net::ERR_FAILED")
                    .to_owned();
                let now_ms = Utc::now().timestamp_millis();

                let maybe_summary = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let is_active =
                        active_tab_ref(&st).and_then(|t| t.session_id.as_deref()) == Some(sid);
                    let mut summary = None;
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        if let Some(p) = tab.pending_requests.remove(&req_id) {
                            let duration_ms = Some((now_ms - p.ts_ms).max(0));
                            tab.push_network(NetworkLogEntry {
                                request_id: req_id,
                                ts_ms: p.ts_ms,
                                method: p.method,
                                url: p.url,
                                resource_type: p.resource_type,
                                status: None,
                                status_text: String::new(),
                                duration_ms,
                                failed: true,
                                error_text,
                            });
                            if is_active {
                                summary = Some(tab.telemetry());
                            }
                        }
                    }
                    summary
                };
                if let Some(summary) = maybe_summary {
                    let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(summary));
                }
            }

            _ => {}
        }
    }

    pub(super) async fn refresh_tab_title(&self, sid: &str) {
        let client = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.cdp.clone()
        };
        let Some(client) = client else {
            return;
        };
        if let Ok(val) = client
            .send_cmd_timeout(
                Some(sid),
                "Runtime.evaluate",
                json!({ "expression": "JSON.stringify({ title: document.title || '', url: location.href || '' })", "returnByValue": true }),
                Duration::from_secs(3),
            )
            .await
        {
            if let Some(raw) = val
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(Value::as_str)
            {
                if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                    let title = parsed.get("title").and_then(Value::as_str).unwrap_or("");
                    let url = parsed.get("url").and_then(Value::as_str).unwrap_or("");
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(tab) = st
                        .tabs
                        .iter_mut()
                        .find(|t| t.session_id.as_deref() == Some(sid))
                    {
                        if !title.is_empty() {
                            tab.title = title.to_owned();
                        }
                        if !url.is_empty() && url != "about:blank" {
                            tab.url = url.to_owned();
                        }
                    }
                }
            }
        }
    }

}
