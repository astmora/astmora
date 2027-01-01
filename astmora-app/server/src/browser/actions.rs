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
    pub async fn open_url(&self, url: &str, new_tab: bool) -> Result<(String, String), String> {
        self.inner.touch();
        if let Some(res) = self
            .exec_on_native_bridge(
                "open",
                json!({
                    "url": url,
                    "new_tab": new_tab,
                }),
            )
            .await
        {
            let val = res?;
            let tab_id = val
                .get("tab_id")
                .and_then(Value::as_str)
                .unwrap_or("t1")
                .to_owned();
            let final_url = val
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or(url)
                .to_owned();
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
            return Ok((tab_id, final_url));
        }
        let client = self.ensure_connected().await?;

        // Decide whether to reuse an existing tab (active or lone about:blank) or create a new target.
        let reuse_target = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let non_blank_count = st
                .tabs
                .iter()
                .filter(|t| !t.url.is_empty() && t.url != "about:blank")
                .count();
            if let Some(same) = st.tabs.iter().find(|t| t.url == url) {
                Some((same.target_id.clone(), true))
            } else if !new_tab {
                st.active_target_id
                    .clone()
                    .or_else(|| st.tabs.last().map(|t| t.target_id.clone()))
                    .map(|id| (id, false))
            } else if non_blank_count == 0 {
                st.tabs.first().map(|t| (t.target_id.clone(), false))
            } else {
                None
            }
        };

        let target_id = if let Some((tid, already_same_url)) = reuse_target {
            let sid = self.attach_target(&client, &tid).await?;
            if !already_same_url {
                client
                    .send_cmd(Some(&sid), "Page.navigate", json!({ "url": url }))
                    .await?;
            }
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.target_id == tid) {
                    tab.url = url.to_owned();
                }
            }
            tid
        } else {
            // Create blank tab first, attach & enable Network/Runtime/Page domains, then navigate
            // so even sub-millisecond localhost assets are 100% captured in DevTools logs.
            let created = client
                .send_cmd(None, "Target.createTarget", json!({ "url": "about:blank" }))
                .await?;
            let tid = created
                .get("targetId")
                .and_then(Value::as_str)
                .ok_or_else(|| "Target.createTarget missing targetId".to_owned())?
                .to_owned();
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.tabs.iter().any(|t| t.target_id == tid) {
                    st.tabs
                        .push(TabState::new(tid.clone(), url.to_owned(), String::new()));
                }
            }
            let sid = self.attach_target(&client, &tid).await?;
            client
                .send_cmd(Some(&sid), "Page.navigate", json!({ "url": url }))
                .await?;
            tid
        };

        self.activate_tab(&target_id).await?;

        // Briefly let initial navigation settle so title & first frame are populated quickly.
        let mgr_bg = self.clone();
        let tid_bg = target_id.clone();
        let seq_before = self.inner.frame_seq.load(Ordering::Acquire);
        let input_before = self.inner.last_input_ms.load(Ordering::Acquire);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(550)).await;
            if let Ok(sid) = mgr_bg.session_id_for_target(&tid_bg) {
                mgr_bg.refresh_tab_title(&sid).await;
                let _ = mgr_bg.inner.stream_tx.send(StreamEvent::Resync);
                if mgr_bg.subscriber_count() > 0
                    && (mgr_bg.last_frame().is_none()
                        || mgr_bg.inner.frame_seq.load(Ordering::Acquire) == seq_before)
                {
                    let _ = mgr_bg
                        .capture_screenshot_internal(true, Some((seq_before, input_before)), None)
                        .await;
                }
            }
        });

        Ok((target_id, url.to_owned()))
    }

    pub async fn activate_tab(&self, target_id: &str) -> Result<(), String> {
        if let Some(res) = self
            .exec_on_native_bridge("switch_tab", json!({ "tab_id": target_id }))
            .await
        {
            res?;
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = None;
            }
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
            return Ok(());
        }
        let client = self.ensure_connected().await?;
        let exists = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.tabs.iter().any(|t| t.target_id == target_id)
        };
        if !exists {
            return Err(format!("browser tab not found: {target_id}"));
        }

        let sid = self.attach_target(&client, target_id).await?;
        let _ = client
            .send_cmd(
                None,
                "Target.activateTarget",
                json!({ "targetId": target_id }),
            )
            .await;

        let (prev_screencast_sid, vp, telemetry) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_target_id = Some(target_id.to_owned());
            st.viewport.target = Some(target_id.to_owned());
            st.last_frame = None;
            let prev = st.screencast_session_id.take();
            let vp = st.viewport.clone();
            let telemetry = active_tab_ref(&st)
                .map(TabState::telemetry)
                .unwrap_or_default();
            (prev, vp, telemetry)
        };

        if let Some(old_sid) = prev_screencast_sid {
            if old_sid != sid {
                let _ = client
                    .send_cmd_timeout(
                        Some(&old_sid),
                        "Page.stopScreencast",
                        json!({}),
                        Duration::from_secs(2),
                    )
                    .await;
            }
        }

        let _ = self.apply_viewport_to_session(&client, &sid, &vp).await;
        let _ = self.inner.stream_tx.send(StreamEvent::Viewport(vp));
        let _ = self.inner.stream_tx.send(StreamEvent::Telemetry(telemetry));
        let _ = self.inner.stream_tx.send(StreamEvent::Resync);

        if self.subscriber_count() > 0 {
            let _ = self.start_screencast_on_active().await;
        }
        Ok(())
    }

    pub async fn close_tab(&self, target_id: &str) -> Result<(), String> {
        if let Some(res) = self
            .exec_on_native_bridge("close_tab", json!({ "tab_id": target_id }))
            .await
        {
            res?;
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = None;
            }
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
            return Ok(());
        }
        let client = self.ensure_connected().await?;
        let _ = client
            .send_cmd(None, "Target.closeTarget", json!({ "targetId": target_id }))
            .await?;

        let next_active = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.tabs.retain(|t| t.target_id != target_id);
            if st.active_target_id.as_deref() == Some(target_id) {
                let fallback = st
                    .tabs
                    .iter()
                    .rev()
                    .find(|t| !t.url.is_empty() && t.url != "about:blank")
                    .or_else(|| st.tabs.last())
                    .map(|t| t.target_id.clone());
                st.active_target_id = fallback.clone();
                if fallback.is_none() {
                    st.last_frame = None;
                }
                fallback
            } else {
                None
            }
        };

        if let Some(next_tid) = next_active {
            let _ = self.activate_tab(&next_tid).await;
        } else {
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        }
        Ok(())
    }

    pub async fn navigate(&self, action: &str, tab_id: Option<&str>) -> Result<(), String> {
        if let Some(res) = self
            .exec_on_native_bridge(
                "navigate",
                json!({ "nav_action": action, "tab_id": tab_id }),
            )
            .await
        {
            res?;
            let _ = self.inner.stream_tx.send(StreamEvent::Resync);
            return Ok(());
        }
        let (client, sid) = self.active_or_target_session(tab_id).await?;
        match action {
            "reload" => {
                client
                    .send_cmd(Some(&sid), "Page.reload", json!({ "ignoreCache": false }))
                    .await?;
            }
            "back" | "forward" => {
                let hist = client
                    .send_cmd(Some(&sid), "Page.getNavigationHistory", json!({}))
                    .await?;
                let current_idx = hist
                    .get("currentIndex")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let entries = hist
                    .get("entries")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let next_idx = if action == "back" {
                    current_idx - 1
                } else {
                    current_idx + 1
                };
                if next_idx < 0 || (next_idx as usize) >= entries.len() {
                    return Ok(());
                }
                let next_entry = &entries[next_idx as usize];
                // Never navigate back onto the synthetic initial `about:blank` history entry.
                if action == "back"
                    && next_idx == 0
                    && next_entry.get("url").and_then(Value::as_str) == Some("about:blank")
                {
                    return Ok(());
                }
                if let Some(entry_id) = next_entry.get("id").and_then(Value::as_i64) {
                    client
                        .send_cmd(
                            Some(&sid),
                            "Page.navigateToHistoryEntry",
                            json!({ "entryId": entry_id }),
                        )
                        .await?;
                }
            }
            other => return Err(format!("unsupported navigate action: {other}")),
        }
        let _ = self.inner.stream_tx.send(StreamEvent::Resync);
        Ok(())
    }

    pub async fn resize(
        &self,
        width: u32,
        height: u32,
        dpr: f64,
        mobile: bool,
        tab_id: Option<&str>,
    ) -> Result<ViewportState, String> {
        if self.has_native_bridge() {
            // Desktop Native WebView viewport is owned by the desktop panel layout;
            // keep its exact CSS dimensions so remote touch coordinates stay 1:1 aligned.
            return Ok(self.current_viewport());
        }
        let w = width.clamp(320, 2560);
        let h = height.clamp(240, 2400);
        let max_dpr = self.max_screencast_dpr();
        let scale = if dpr.is_finite() {
            dpr.clamp(1.0, max_dpr)
        } else {
            1.0
        };

        let vp = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.viewport = ViewportState {
                width: w,
                height: h,
                dpr: scale,
                mobile,
                target: tab_id
                    .map(ToOwned::to_owned)
                    .or_else(|| st.active_target_id.clone()),
            };
            st.viewport.clone()
        };

        if let Ok((client, sid)) = self.active_or_target_session(tab_id).await {
            self.apply_viewport_to_session(&client, &sid, &vp).await?;
            if self.subscriber_count() > 0 {
                let _ = self.restart_screencast(&client, &sid, &vp).await;
            }
        }
        let _ = self.inner.stream_tx.send(StreamEvent::Viewport(vp.clone()));
        Ok(vp)
    }

    pub(super) async fn apply_viewport_to_session(
        &self,
        client: &CdpClient,
        sid: &str,
        vp: &ViewportState,
    ) -> Result<(), String> {
        // Under Chromium `--force-device-scale-factor=2`, passing `deviceScaleFactor: 1.0`
        // causes Blink's Input.dispatchMouseEvent to double pointer coordinates (2x offset).
        // Keeping emulation scale at 2.0 when requested DPR is 1.0 preserves exact 1:1 mouse
        // coordinates while `Page.startScreencast`'s `maxWidth`/`maxHeight` emits exact 1x pixels.
        let emulate_dpr = if (vp.dpr - 1.0).abs() < 0.01 {
            2.0
        } else {
            vp.dpr
        };
        client
            .send_cmd(
                Some(sid),
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": vp.width,
                    "height": vp.height,
                    "deviceScaleFactor": emulate_dpr,
                    "mobile": vp.mobile,
                }),
            )
            .await?;
        Ok(())
    }

    pub async fn start_screencast_on_active(&self) -> Result<(), String> {
        if self.has_native_bridge() {
            self.push_native_bridge_msg(json!({ "type": "stream_control", "active": true }));
            return Ok(());
        }
        let (client, sid) = self.active_or_target_session(None).await?;
        let vp = self.current_viewport();
        self.restart_screencast(&client, &sid, &vp).await
    }

    pub(super) async fn restart_screencast(
        &self,
        client: &CdpClient,
        sid: &str,
        vp: &ViewportState,
    ) -> Result<(), String> {
        let prev_sid = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.screencast_session_id.replace(sid.to_owned())
        };
        if let Some(old_sid) = prev_sid {
            let _ = client
                .send_cmd_timeout(
                    Some(&old_sid),
                    "Page.stopScreencast",
                    json!({}),
                    Duration::from_secs(2),
                )
                .await;
        }
        let (max_w, max_h) = expected_screencast_pixel_size(vp);
        let stream_params = match self.effective_screencast_format() {
            ScreencastFormat::Png => json!({
                "format": "png",
                "maxWidth": max_w,
                "maxHeight": max_h,
                "everyNthFrame": 1,
            }),
            ScreencastFormat::Jpeg { quality } => json!({
                "format": "jpeg",
                "quality": quality,
                "maxWidth": max_w,
                "maxHeight": max_h,
                "everyNthFrame": 1,
            }),
        };
        let seq_before = self.inner.frame_seq.load(Ordering::Acquire);
        let input_before = self.inner.last_input_ms.load(Ordering::Acquire);
        client
            .send_cmd(Some(sid), "Page.startScreencast", stream_params)
            .await?;

        // Fallback frame only if Page.startScreencast doesn't deliver one within 220ms
        // (avoids calling Page.captureScreenshot concurrently with active screencast ticks).
        let mgr = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(220)).await;
            if mgr.inner.frame_seq.load(Ordering::Acquire) == seq_before
                && mgr.subscriber_count() > 0
            {
                let _ = mgr
                    .capture_screenshot_internal(true, Some((seq_before, input_before)), None)
                    .await;
            }
        });
        Ok(())
    }

    pub async fn stop_screencast(&self) {
        if self.has_native_bridge() {
            self.push_native_bridge_msg(json!({ "type": "stream_control", "active": false }));
        }
        let (client_opt, sid_opt) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.stream_format_override = None;
            (st.cdp.clone(), st.screencast_session_id.take())
        };
        if let (Some(client), Some(sid)) = (client_opt, sid_opt) {
            let _ = client
                .send_cmd_timeout(
                    Some(&sid),
                    "Page.stopScreencast",
                    json!({}),
                    Duration::from_secs(2),
                )
                .await;
        }
    }

    pub async fn capture_and_broadcast_frame(&self) -> Result<Bytes, String> {
        let seq_before = self.inner.frame_seq.load(Ordering::Acquire);
        let input_before = self.inner.last_input_ms.load(Ordering::Acquire);
        self.capture_screenshot_internal(true, Some((seq_before, input_before)), None)
            .await
    }

    pub async fn capture_screenshot_only(&self) -> Result<Bytes, String> {
        self.capture_screenshot_internal(false, None, None).await
    }

    pub async fn capture_screenshot_for_tab(&self, tab_id: Option<&str>) -> Result<Bytes, String> {
        self.capture_screenshot_internal(false, None, tab_id).await
    }

    pub(super) async fn capture_screenshot_internal(
        &self,
        broadcast: bool,
        stale_guard: Option<(u64, u64)>,
        tab_id: Option<&str>,
    ) -> Result<Bytes, String> {
        let (client, sid) = self.active_or_target_session(tab_id).await?;
        let vp = self.current_viewport();
        let emulate_dpr = if (vp.dpr - 1.0).abs() < 0.01 {
            2.0
        } else {
            vp.dpr
        };
        let clip_scale = (vp.dpr / emulate_dpr).clamp(0.5, 2.0);
        // For remote JPEG streams over slower links, keep idle crisp settle frames lightweight
        // high-quality JPEG (~150KB) instead of multi-MB lossless PNGs that stall scroll resumption.
        let use_hq_jpeg = broadcast
            && matches!(self.effective_screencast_format(), ScreencastFormat::Jpeg { .. })
            && self.recent_frame_send_ms() > 35;
        let capture_params = if (clip_scale - 1.0).abs() < 0.01 {
            if use_hq_jpeg {
                json!({ "format": "jpeg", "quality": 92 })
            } else {
                json!({ "format": "png" })
            }
        } else {
            // `Page.captureScreenshot` `clip.x`/`clip.y` are in CSS document coordinates;
            // align to the live scrolled viewport so crisp settle frames NEVER jump to top!
            let (page_x, page_y) = client
                .send_cmd_timeout(
                    Some(&sid),
                    "Page.getLayoutMetrics",
                    json!({}),
                    Duration::from_secs(2),
                )
                .await
                .ok()
                .and_then(|m| m.get("cssLayoutViewport").cloned())
                .map(|lv| {
                    (
                        lv.get("pageX").and_then(Value::as_f64).unwrap_or(0.0),
                        lv.get("pageY").and_then(Value::as_f64).unwrap_or(0.0),
                    )
                })
                .unwrap_or((0.0, 0.0));
            if use_hq_jpeg {
                json!({
                    "format": "jpeg",
                    "quality": 92,
                    "clip": {
                        "x": page_x,
                        "y": page_y,
                        "width": vp.width,
                        "height": vp.height,
                        "scale": clip_scale,
                    }
                })
            } else {
                json!({
                    "format": "png",
                    "clip": {
                        "x": page_x,
                        "y": page_y,
                        "width": vp.width,
                        "height": vp.height,
                        "scale": clip_scale,
                    }
                })
            }
        };
        let res = client
            .send_cmd_timeout(
                Some(&sid),
                "Page.captureScreenshot",
                capture_params,
                Duration::from_secs(5),
            )
            .await?;
        let b64 = res
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| "Page.captureScreenshot missing data".to_owned())?;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("decode screenshot failed: {e}"))?;
        let bytes = Bytes::from(raw);
        if broadcast {
            if let Some((expected_seq, expected_input)) = stale_guard {
                if self.inner.frame_seq.load(Ordering::Acquire) != expected_seq
                    || self.inner.last_input_ms.load(Ordering::Acquire) != expected_input
                {
                    return Ok(bytes);
                }
            }
            self.inner.last_crisp_ms.store(
                Utc::now().timestamp_millis().max(0) as u64,
                Ordering::Relaxed,
            );
            {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = Some(bytes.clone());
            }
            let _ = self.inner.stream_tx.send(StreamEvent::Frame(bytes.clone()));
        } else {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.last_frame.is_none() {
                st.last_frame = Some(bytes.clone());
            }
        }
        Ok(bytes)
    }

    /// Dispatches a real mouse/wheel/keyboard/text event from `/api/browser/stream` (or Agent) to active tab.
    pub async fn dispatch_input(&self, msg: &Value) -> Result<(), String> {
        let Some(kind) = msg.get("type").and_then(Value::as_str) else {
            return Ok(());
        };
        if kind == "resize" {
            if let Some(fmt) = parse_client_screencast_format(
                msg.get("format").and_then(Value::as_str),
                msg.get("quality").and_then(Value::as_u64),
            ) {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.stream_format_override = Some(fmt);
            }
            let w = msg.get("width").and_then(Value::as_u64).unwrap_or(1280) as u32;
            let h = msg.get("height").and_then(Value::as_u64).unwrap_or(800) as u32;
            let dpr = msg.get("dpr").and_then(Value::as_f64).unwrap_or(1.5);
            let mobile = msg.get("mobile").and_then(Value::as_bool).unwrap_or(false);
            let _ = self.resize(w, h, dpr, mobile, None).await?;
            return Ok(());
        }
        if kind == "stream_prefs" {
            if let Some(fmt) = parse_client_screencast_format(
                msg.get("format").and_then(Value::as_str),
                msg.get("quality").and_then(Value::as_u64),
            ) {
                let changed = {
                    let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let prev = st.stream_format_override;
                    st.stream_format_override = Some(fmt);
                    prev != Some(fmt)
                };
                if changed && self.subscriber_count() > 0 && !self.has_native_bridge() {
                    if let Ok((client, sid)) = self.active_or_target_session(None).await {
                        let vp = self.current_viewport();
                        let _ = self.restart_screencast(&client, &sid, &vp).await;
                    }
                }
            }
            return Ok(());
        }
        self.inner.last_input_ms.store(
            Utc::now().timestamp_millis().max(0) as u64,
            Ordering::Relaxed,
        );

        if self.has_native_bridge() {
            match kind {
                "pointermove" | "pointerdown" => return Ok(()),
                "pointerup" => {
                    let x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                    let y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                    if let Some(res) = self
                        .exec_on_native_bridge("click", json!({ "x": x, "y": y, "remote": true }))
                        .await
                    {
                        res?;
                    }
                }
                "scroll" => {
                    let delta_x = msg.get("deltaX").and_then(Value::as_f64).unwrap_or(0.0);
                    let delta_y = msg.get("deltaY").and_then(Value::as_f64).unwrap_or(0.0);
                    if let Some(res) = self
                        .exec_on_native_bridge(
                            "scroll",
                            json!({ "delta_x": delta_x, "delta_y": delta_y, "remote": true }),
                        )
                        .await
                    {
                        res?;
                    }
                }
                "type" => {
                    let text = msg.get("text").and_then(Value::as_str).unwrap_or("");
                    if !text.is_empty() {
                        if let Some(res) = self
                            .exec_on_native_bridge("type", json!({ "text": text, "remote": true }))
                            .await
                        {
                            res?;
                        }
                    }
                }
                "key" => {
                    let raw_key = msg.get("key").and_then(Value::as_str).unwrap_or("");
                    if !raw_key.is_empty() {
                        if let Some(res) = self
                            .exec_on_native_bridge("key", json!({ "key": raw_key, "remote": true }))
                            .await
                        {
                            res?;
                        }
                    }
                }
                _ => {}
            }
            return Ok(());
        }

        let (client, sid) = self.active_or_target_session(None).await?;
        match kind {
            "pointermove" => {
                let x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                let y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                let buttons = msg.get("buttons").and_then(Value::as_u64).unwrap_or(0);
                client.send_fire_and_forget(
                    Some(&sid),
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseMoved",
                        "x": x,
                        "y": y,
                        "buttons": buttons,
                    }),
                )?;
            }
            "pointerdown" | "pointerup" => {
                let x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                let y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                let button = msg.get("button").and_then(Value::as_str).unwrap_or("left");
                let buttons = msg.get("buttons").and_then(Value::as_u64).unwrap_or(1);
                let click_count = msg.get("click_count").and_then(Value::as_u64).unwrap_or(1);
                let cdp_type = if kind == "pointerdown" {
                    "mousePressed"
                } else {
                    "mouseReleased"
                };
                client
                    .send_cmd(
                        Some(&sid),
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": cdp_type,
                            "x": x,
                            "y": y,
                            "button": button,
                            "buttons": buttons,
                            "clickCount": click_count,
                        }),
                    )
                    .await?;
            }
            "scroll" => {
                let x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                let y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                let delta_x = msg.get("deltaX").and_then(Value::as_f64).unwrap_or(0.0);
                let delta_y = msg.get("deltaY").and_then(Value::as_f64).unwrap_or(0.0);
                client.send_fire_and_forget(
                    Some(&sid),
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseWheel",
                        "x": x,
                        "y": y,
                        "deltaX": delta_x,
                        "deltaY": delta_y,
                    }),
                )?;
            }
            "type" => {
                let text = msg.get("text").and_then(Value::as_str).unwrap_or("");
                if !text.is_empty() {
                    client
                        .send_cmd(Some(&sid), "Input.insertText", json!({ "text": text }))
                        .await?;
                }
            }
            "key" => {
                let raw_key = msg.get("key").and_then(Value::as_str).unwrap_or("");
                if !raw_key.is_empty() {
                    self.dispatch_mapped_key(&client, &sid, raw_key).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) async fn dispatch_mapped_key(
        &self,
        client: &CdpClient,
        sid: &str,
        raw_key: &str,
    ) -> Result<(), String> {
        let mapped = map_key_combo(raw_key);
        let mut down = json!({
            "type": "rawKeyDown",
            "key": mapped.key,
            "code": mapped.code,
            "windowsVirtualKeyCode": mapped.windows_vk,
            "nativeVirtualKeyCode": mapped.windows_vk,
            "modifiers": mapped.modifiers,
        });
        if !mapped.commands.is_empty() {
            down["commands"] = json!(mapped.commands);
        }
        client
            .send_cmd(Some(sid), "Input.dispatchKeyEvent", down)
            .await?;

        if let Some(ch) = mapped.text {
            client
                .send_cmd(
                    Some(sid),
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "char",
                        "text": ch,
                        "unmodifiedText": ch,
                        "key": mapped.key,
                        "code": mapped.code,
                        "windowsVirtualKeyCode": mapped.windows_vk,
                        "modifiers": mapped.modifiers,
                    }),
                )
                .await?;
        }

        client
            .send_cmd(
                Some(sid),
                "Input.dispatchKeyEvent",
                json!({
                    "type": "keyUp",
                    "key": mapped.key,
                    "code": mapped.code,
                    "windowsVirtualKeyCode": mapped.windows_vk,
                    "nativeVirtualKeyCode": mapped.windows_vk,
                    "modifiers": mapped.modifiers,
                }),
            )
            .await?;
        Ok(())
    }

    /// Inspects the DOM element at `(x, y)` or matching CSS `selector` on the active/specified tab.
    pub async fn inspect_element(
        &self,
        x: Option<f64>,
        y: Option<f64>,
        selector: Option<&str>,
        tab_id: Option<&str>,
    ) -> Result<Value, String> {
        if let Some(res) = self
            .exec_on_native_bridge(
                "inspect",
                json!({
                    "x": x,
                    "y": y,
                    "selector": selector,
                    "tab_id": tab_id,
                }),
            )
            .await
        {
            let val = res?;
            return Ok(val.get("element").cloned().unwrap_or(val));
        }
        let (client, sid) = self.active_or_target_session(tab_id).await?;
        let js = inspect_element_js(x, y, selector);
        let res = client
            .send_cmd(
                Some(&sid),
                "Runtime.evaluate",
                json!({
                    "expression": js,
                    "returnByValue": true,
                    "awaitPromise": false,
                }),
            )
            .await?;
        if let Some(ex) = res.get("exceptionDetails") {
            return Err(format!("DOM 拾取脚本异常: {ex}"));
        }
        let mut element = res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        if element.is_null() {
            return Err("未在该位置拾取到 DOM 元素".to_owned());
        }

        // Attach recent Console errors for the inspected tab.
        let recent_errors: Vec<Value> = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let tab = tab_id
                .and_then(|id| st.tabs.iter().find(|t| t.target_id == id))
                .or_else(|| active_tab_ref(&st));
            tab.map(|t| {
                t.console_logs
                    .iter()
                    .rev()
                    .filter(|c| matches!(c.level.as_str(), "error" | "exception"))
                    .take(5)
                    .map(|c| {
                        json!({
                            "level": c.level,
                            "text": c.text,
                            "url": c.url,
                            "line": c.line,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
        };
        if let Some(obj) = element.as_object_mut() {
            obj.insert("consoleErrors".to_owned(), json!(recent_errors));
        }
        Ok(element)
    }

    /// Returns console and network DevTools logs for the specified/active tab (optionally clearing them).
    pub fn get_logs(&self, tab_id: Option<&str>, clear: bool) -> Value {
        if self.has_native_bridge() {
            let mut guard = self
                .inner
                .native_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(bridge) = guard.as_mut() {
                if clear {
                    let empty = json!({
                        "console": [],
                        "network": [],
                        "summary": TelemetrySummary::default(),
                    });
                    bridge.logs_json = empty.clone();
                    let _ = bridge.tx.send(
                        json!({
                            "type": "exec",
                            "req_id": "clear_logs_http",
                            "action": "clear_logs",
                            "params": {},
                        })
                        .to_string(),
                    );
                    drop(guard);
                    let _ = self
                        .inner
                        .stream_tx
                        .send(StreamEvent::Telemetry(TelemetrySummary::default()));
                    return empty;
                }
                return bridge.logs_json.clone();
            }
        }
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let active_id = st.active_target_id.clone();
        let target = tab_id.or(active_id.as_deref());
        let Some(tab) = target.and_then(|id| st.tabs.iter_mut().find(|t| t.target_id == id)) else {
            return json!({
                "console": [],
                "network": [],
                "summary": TelemetrySummary::default(),
            });
        };
        if clear {
            tab.console_logs.clear();
            tab.network_logs.clear();
            let summary = tab.telemetry();
            let _ = self
                .inner
                .stream_tx
                .send(StreamEvent::Telemetry(summary.clone()));
            return json!({
                "console": [],
                "network": [],
                "summary": summary,
            });
        }
        let console: Vec<ConsoleLogEntry> = tab.console_logs.iter().cloned().collect();
        let network: Vec<NetworkLogEntry> = tab.network_logs.iter().cloned().collect();
        let summary = tab.telemetry();
        json!({
            "console": console,
            "network": network,
            "summary": summary,
        })
    }

}
