use std::{collections::HashSet, sync::Arc, time::Duration};

use astmora_control::ControlRpcRequest;
use astmora_mesh::proto::PeerRelation;
use async_trait::async_trait;
use serde_json::{json, Map, Value};

use crate::{
    bus::AttentionBus,
    domain::{AgentConfig, SessionKind},
    llm::{ImageAttachment, ToolDefinition},
    mesh::MeshManager,
    runtime::{
        HubToolScope, RuntimeHook, ToolContext, ToolExecutionOutput, ToolProvider,
        ToolSafetyClass, TurnOriginDevice,
    },
};

use super::{
    live_control::{
        execute_live_input, overlay_event_from_params, preview_overlay_for_rpc, LiveConfirmBroker,
    },
    takeover::{
        build_ai_gesture_event, is_mutating_control_action, ControlMode, DeviceTakeoverArbiter,
        TakeoverInitiator,
    },
    DeviceHub,
};

pub const DEVICE_CONTROL_TOOL_PROVIDER_ID: &str = "astmora-device-control";
pub const DEVICE_CONTROL_TOOL_NAME: &str = "device_control";
pub const ORIGIN_DEVICE_PROMPT_HOOK_ID: &str = "astmora-origin-device-prompt";

/// Injects the originating client device (`TurnOriginDevice`) into the session's system prompt
/// so the Agent knows which computer/phone sent the current message and routes interactive
/// browser/desktop actions there by default.
pub struct OriginDevicePromptHook {
    store: Arc<std::sync::Mutex<std::collections::HashMap<(String, String), TurnOriginDevice>>>,
}

impl OriginDevicePromptHook {
    pub fn new(
        store: Arc<std::sync::Mutex<std::collections::HashMap<(String, String), TurnOriginDevice>>>,
    ) -> Self {
        Self { store }
    }
}

#[async_trait]
impl RuntimeHook for OriginDevicePromptHook {
    fn id(&self) -> &str {
        ORIGIN_DEVICE_PROMPT_HOOK_ID
    }

    fn extra_system_prompt_for_session(
        &self,
        agent: &AgentConfig,
        kind: SessionKind,
        session_id: &str,
    ) -> Option<String> {
        if !matches!(kind, SessionKind::Main | SessionKind::Fork) {
            return None;
        }
        let origin = self
            .store
            .lock()
            .ok()
            .and_then(|g| g.get(&(agent.id.clone(), session_id.to_owned())).cloned())?;
        let label = origin
            .device_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&origin.device_id);
        let plat_part = origin
            .platform
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|p| format!(", platform={p}"))
            .unwrap_or_default();
        Some(format!(
            "## 当前发信客户端设备（就近执行路由）\n\
用户本轮消息来自设备「{label}」（id=`{}`{plat_part}）。\n\
- 涉及「打开浏览器 / 打开网址 / 操作桌面 / 截屏 / 键鼠 / 剪贴板」等面对用户的设备交互，默认在发信设备「{label}」上执行（调用 `device_control` 且省略 `device_id` 时会自动路由到该设备；打开网页直接用 `device_control(action=\"open_url\", url=\"https://...\")`）。\n\
- 仅当用户明确点名其他设备（如“在家庭服务器上打开”“在手机上操作”）时，才显式传入目标 `device_id`；而知识库、记忆、文件与任务数据仍保存在当前主机。",
            origin.device_id
        ))
    }
}

const DEFAULT_CONTROL_TIMEOUT_MS: u64 = 25_000;
const APPROVAL_CONTROL_TIMEOUT_MS: u64 = 70_000;
const MAX_CONTROL_TIMEOUT_MS: u64 = 120_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnlineControlDevice {
    pub id: String,
    pub node_id: String,
    pub name: String,
    pub kind: String,
    pub host_platform: String,
    pub is_local: bool,
    pub online: bool,
}

impl OnlineControlDevice {
    pub fn is_phone(&self) -> bool {
        self.kind == "phone"
    }
}

#[derive(Clone, Debug)]
struct ControlDeviceEntry {
    id: String,
    node_id: String,
    kind: &'static str,
    name: String,
    host_platform: String,
    is_local: bool,
    online: bool,
    h264_supported: bool,
    relation: &'static str,
    requires_approval: bool,
    transport: &'static str,
}

impl ControlDeviceEntry {
    fn is_phone(&self) -> bool {
        self.kind == "phone"
    }

    /// The key the caller may pass as `device_id` to unambiguously target this entry
    /// (fb_f1820217a650 ②). Always `id` — kept as a helper so the contract stays
    /// documented in one place even if keying rules evolve.
    fn invoke_id(&self) -> &str {
        &self.id
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            // Directly usable as `device_id` in subsequent device_control calls —
            // same value as `id`, surfaced explicitly so list output is self-documenting.
            "invoke_id": self.invoke_id(),
            "node_id": self.node_id,
            "kind": self.kind,
            "name": self.name,
            "host_platform": self.host_platform,
            "is_local": self.is_local,
            "online": self.online,
            "h264_supported": self.h264_supported,
            "relation": self.relation,
            "requires_approval": self.requires_approval,
            "transport": self.transport,
        })
    }
}

fn normalize_os(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "windows" | "win32" | "win" => "windows".to_owned(),
        "linux" => "linux".to_owned(),
        "macos" | "darwin" | "osx" => "macos".to_owned(),
        "android" => "android".to_owned(),
        "harmonyos" | "ohos" => "harmonyos".to_owned(),
        other => other.to_owned(),
    }
}

fn is_mobile_os(os: &str) -> bool {
    matches!(os, "android" | "harmonyos")
}

/// Native `astmora-control` + `astmora-mesh` + Android `/ws` ToolProvider exposing
/// `device_control` directly to AI agents without any external CLI dependency.
pub struct DeviceControlToolProvider {
    hub: DeviceHub,
    mesh: Option<MeshManager>,
    bus: Option<AttentionBus>,
}

impl DeviceControlToolProvider {
    pub fn new(hub: DeviceHub, mesh: Option<MeshManager>) -> Self {
        Self {
            hub,
            mesh,
            bus: None,
        }
    }

    pub fn with_bus(
        hub: DeviceHub,
        mesh: Option<MeshManager>,
        bus: Option<AttentionBus>,
    ) -> Self {
        Self { hub, mesh, bus }
    }

    pub fn into_arc(self) -> Arc<dyn ToolProvider> {
        Arc::new(self)
    }

    /// Resolves `device_id` (`"local"` or node id / name) and executes a raw or composite control RPC.
    pub async fn invoke_rpc_for_device_id(
        &self,
        device_id: &str,
        rpc_action: &str,
        params: Value,
        timeout_ms: Option<u64>,
    ) -> Result<Value, String> {
        let target = self
            .resolve_target_device(&json!({ "device_id": device_id }), None, None)
            .await?;
        self.invoke_on_device(&target, rpc_action, params, timeout_ms)
            .await
    }

    /// Returns `true` when `device_id` resolves to a mobile/phone target rather than desktop.
    pub async fn is_phone_device_id(&self, device_id: &str) -> bool {
        self.resolve_target_device(&json!({ "device_id": device_id }), None, None)
            .await
            .is_ok_and(|entry| entry.is_phone())
    }

    /// Lists all currently online control-capable local, Mesh, and mobile devices.
    pub async fn list_online_control_devices(&self) -> Vec<OnlineControlDevice> {
        self.collect_devices(false)
            .await
            .into_iter()
            .filter(|d| d.online)
            .map(|d| OnlineControlDevice {
                id: d.id,
                node_id: d.node_id,
                name: d.name,
                kind: d.kind.to_owned(),
                host_platform: d.host_platform,
                is_local: d.is_local,
                online: d.online,
            })
            .collect()
    }

    /// Resolves `"local"`, `"self"`, device name, or canonical ID/node ID into an online control device.
    pub async fn resolve_device_identity(
        &self,
        requested: Option<&str>,
    ) -> Option<OnlineControlDevice> {
        let args = match requested.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => json!({ "device_id": id }),
            None => json!({}),
        };
        self.resolve_target_device(&args, None, None)
            .await
            .ok()
            .map(|d| OnlineControlDevice {
                id: d.id,
                node_id: d.node_id,
                name: d.name,
                kind: d.kind.to_owned(),
                host_platform: d.host_platform,
                is_local: d.is_local,
                online: d.online,
            })
    }

    async fn collect_devices(&self, refresh: bool) -> Vec<ControlDeviceEntry> {
        let (self_node_id, self_name) = match &self.mesh {
            Some(mesh) => mesh.local_device_identity().await,
            None => (String::new(), String::new()),
        };
        let local_os = normalize_os(astmora_control::host_platform());
        let local_id = if self_node_id.is_empty() {
            "local".to_owned()
        } else {
            self_node_id.clone()
        };
        let local_label = if self_name.trim().is_empty() {
            if is_mobile_os(&local_os) {
                "本机手机".to_owned()
            } else {
                "本机桌面".to_owned()
            }
        } else {
            self_name
        };

        let mut seen_ids: HashSet<String> = HashSet::new();
        seen_ids.insert(local_id.clone());

        let mut devices = vec![ControlDeviceEntry {
            id: local_id.clone(),
            node_id: local_id,
            kind: if is_mobile_os(&local_os) {
                "phone"
            } else {
                "desktop"
            },
            name: local_label,
            host_platform: local_os.clone(),
            is_local: true,
            online: true,
            h264_supported: matches!(local_os.as_str(), "windows" | "linux" | "macos" | "android"),
            relation: "self",
            requires_approval: false,
            transport: "local",
        }];

        if let Some(ref mesh) = self.mesh {
            for node in mesh.control_nodes(refresh).await {
                let has_control_flag = node
                    .capabilities
                    .extra
                    .get("control_v1")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !has_control_flag || !seen_ids.insert(node.node_id.clone()) {
                    continue;
                }
                let os = normalize_os(&node.os);
                let mobile = is_mobile_os(&os);
                let label = if node.name.trim().is_empty() {
                    node.node_id.chars().take(12).collect::<String>()
                } else {
                    node.name.clone()
                };
                let relation = match node.relation {
                    PeerRelation::SelfAccount => "self",
                    PeerRelation::MeshGroup => "mesh_group",
                    PeerRelation::GroupPeer => "group_peer",
                    PeerRelation::PeerGrant => "peer",
                };
                let requires_approval = !matches!(
                    node.relation,
                    PeerRelation::SelfAccount | PeerRelation::MeshGroup
                );
                devices.push(ControlDeviceEntry {
                    id: node.node_id.clone(),
                    node_id: node.node_id,
                    kind: if mobile { "phone" } else { "desktop" },
                    name: label,
                    host_platform: os.clone(),
                    is_local: false,
                    online: node.online,
                    h264_supported: matches!(os.as_str(), "windows" | "linux" | "macos" | "android")
                        || !mobile,
                    relation,
                    requires_approval,
                    transport: "mesh",
                });
            }
        }

        for mob in self.hub.online_control_mobile_devices() {
            if let Some(ref mesh_nid) = mob.mesh_node_id {
                if !mesh_nid.trim().is_empty() {
                    devices.retain(|d| d.id != *mesh_nid);
                    seen_ids.remove(mesh_nid);
                }
            }
            if !seen_ids.insert(mob.id.clone()) {
                continue;
            }
            let os = mob
                .os
                .as_deref()
                .map(normalize_os)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "android".to_owned());
            let label = if mob.name.trim().is_empty() {
                mob.id.clone()
            } else {
                mob.name.clone()
            };
            devices.push(ControlDeviceEntry {
                id: mob.id.clone(),
                node_id: mob.mesh_node_id.unwrap_or(mob.id),
                kind: "phone",
                name: label,
                host_platform: os,
                is_local: false,
                online: mob.online,
                h264_supported: true,
                relation: "self",
                requires_approval: false,
                transport: "ws_bridge",
            });
        }

        devices
    }

    fn match_origin_device(
        devices: &[ControlDeviceEntry],
        origin: &TurnOriginDevice,
        target_kind: Option<&str>,
    ) -> Option<ControlDeviceEntry> {
        let oid = origin.device_id.trim();
        let kind_ok = |d: &ControlDeviceEntry| match target_kind {
            Some("phone") => d.is_phone(),
            Some("desktop") => !d.is_phone(),
            _ => true,
        };
        if !oid.is_empty() {
            if let Some(exact) = devices
                .iter()
                .find(|d| d.online && kind_ok(d) && (d.id == oid || d.node_id == oid))
            {
                return Some(exact.clone());
            }
        }
        if let Some(name) = origin
            .device_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let lower = name.to_ascii_lowercase();
            let by_name: Vec<&ControlDeviceEntry> = devices
                .iter()
                .filter(|d| d.online && kind_ok(d) && d.name.to_ascii_lowercase() == lower)
                .collect();
            if by_name.len() == 1 {
                return Some(by_name[0].clone());
            }
        }
        None
    }

    async fn resolve_target_device(
        &self,
        args: &Value,
        preferred_kind: Option<&str>,
        origin_device: Option<&TurnOriginDevice>,
    ) -> Result<ControlDeviceEntry, String> {
        let devices = self.collect_devices(false).await;
        let requested_id = args
            .get("device_id")
            .or_else(|| args.get("device"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if let Some(raw) = requested_id {
            if raw.eq_ignore_ascii_case("local") || raw.eq_ignore_ascii_case("self") {
                if let Some(local) = devices.iter().find(|d| d.is_local) {
                    return Ok(local.clone());
                }
            }
            if let Some(exact) = devices
                .iter()
                .find(|d| d.id == raw || d.node_id == raw)
            {
                if !exact.online {
                    return Err(format!("设备 `{}`（{}）当前离线", exact.name, exact.id));
                }
                return Ok(exact.clone());
            }
            let lower = raw.to_ascii_lowercase();
            let by_name: Vec<&ControlDeviceEntry> = devices
                .iter()
                .filter(|d| d.online && d.name.to_ascii_lowercase() == lower)
                .collect();
            if by_name.len() == 1 {
                return Ok(by_name[0].clone());
            }
            let partial: Vec<&ControlDeviceEntry> = devices
                .iter()
                .filter(|d| d.online && d.name.to_ascii_lowercase().contains(&lower))
                .collect();
            if partial.len() == 1 {
                return Ok(partial[0].clone());
            }
            let summary = devices
                .iter()
                .filter(|d| d.online)
                .map(|d| format!("{} ({}, {})", d.name, d.id, d.kind))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "未找到匹配的在线设备 `{raw}`。当前在线可控设备：{}",
                if summary.is_empty() {
                    "无".to_owned()
                } else {
                    summary
                }
            ));
        }

        let explicit_kind = args
            .get("kind")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s == "phone" || s == "desktop");
        let target_kind = explicit_kind.as_deref().or(preferred_kind);

        if target_kind == Some("phone") {
            if let Some(origin) = origin_device {
                if let Some(matched) = Self::match_origin_device(&devices, origin, Some("phone")) {
                    return Ok(matched);
                }
            }
            let phones: Vec<&ControlDeviceEntry> = devices
                .iter()
                .filter(|d| d.online && d.is_phone())
                .collect();
            return match phones.len() {
                0 => Err(
                    "当前没有在线的 Android 手机设备。请确认手机端 Astmora App 已连接本服务并保持在线。"
                        .to_owned(),
                ),
                1 => Ok(phones[0].clone()),
                _ => {
                    let list = phones
                        .iter()
                        .map(|d| format!("{} (`{}`)", d.name, d.id))
                        .collect::<Vec<_>>()
                        .join("、");
                    Err(format!(
                        "检测到多台在线手机（{list}），请在参数中传入 `device_id` 指定目标设备。"
                    ))
                }
            };
        }

        // Default to the originating client device (computer/phone where the user sent the message)
        // when online and compatible with the requested action kind.
        if let Some(origin) = origin_device {
            if let Some(matched) = Self::match_origin_device(&devices, origin, target_kind) {
                return Ok(matched);
            }
        }

        // fb_f1820217a650 ①: no device_id, no kind hint that picked a unique phone, and no
        // originating client device (agent/MCP calls have `origin_device = None`). Falling
        // through to the local desktop here would silently screenshot / click the real host
        // screen. Refuse instead and list the online devices with their invoke ids.
        if origin_device.is_none() {
            let online: Vec<&ControlDeviceEntry> =
                devices.iter().filter(|d| d.online).collect();
            let list = online
                .iter()
                .map(|d| {
                    format!(
                        "{}（invoke_id=`{}`，kind={}，transport={}）",
                        d.name,
                        d.invoke_id(),
                        d.kind,
                        d.transport
                    )
                })
                .collect::<Vec<_>>()
                .join("；");
            return Err(format!(
                "device_control 需要显式 `device_id` 才能对设备执行 `{}` 类动作：agent 调用没有来源设备，\
                 不会自动回落到本机桌面（避免误截/误控真实主屏）。请从下列在线设备中选择 `device_id`：{}",
                preferred_kind.unwrap_or("observe/act"),
                if list.is_empty() {
                    "当前没有在线设备（可先执行 device_control(action=\"list\", refresh=true)）".to_owned()
                } else {
                    list
                }
            ));
        }

        if let Some(local) = devices.iter().find(|d| d.is_local && d.online) {
            return Ok(local.clone());
        }
        devices
            .into_iter()
            .find(|d| d.online)
            .ok_or_else(|| "当前没有可用的在线控制设备".to_owned())
    }

    async fn invoke_on_device(
        &self,
        target: &ControlDeviceEntry,
        rpc_action: &str,
        mut params: Value,
        timeout_override_ms: Option<u64>,
    ) -> Result<Value, String> {
        if !params.is_object() {
            params = json!({});
        }
        if rpc_action == "device.control" || rpc_action == "desktop.control" {
            let mode = params
                .get("mode")
                .or_else(|| params.get("action"))
                .and_then(Value::as_str)
                .unwrap_or("status")
                .trim()
                .to_ascii_lowercase();
            let handle_arbiter = rpc_action == "device.control"
                || target.is_phone()
                || matches!(
                    mode.as_str(),
                    "human_takeover"
                        | "takeover"
                        | "pause_agent"
                        | "resume_agent"
                        | "release_takeover"
                        | "hand_to_agent"
                        | "set_mode"
                        | "emergency_stop"
                );
            if handle_arbiter {
                let arbiter = DeviceTakeoverArbiter::global();
                let snap = match mode.as_str() {
                    "human_takeover" | "takeover" | "pause_agent" => {
                        let reason = params
                            .get("reason")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        if target.is_local && target.id != "local" {
                            let _ = arbiter.set_human_takeover_by(
                                "local",
                                reason.clone(),
                                TakeoverInitiator::AgentTool,
                            );
                        }
                        arbiter.set_human_takeover_by(&target.id, reason, TakeoverInitiator::AgentTool)
                    }
                    "resume_agent" | "release_takeover" | "hand_to_agent" => {
                        // fb_cc7f35537a33: an AI tool must not be able to lift a *user-initiated*
                        // takeover. Route through `resume_agent_by(AgentTool)`: if the current
                        // stop is user-attributed, the arbiter returns a denial and we surface
                        // it as a tool_error instead of a fake success.
                        if target.is_local && target.id != "local" {
                            let _ = arbiter.resume_agent_by("local", TakeoverInitiator::AgentTool);
                        }
                        match arbiter.resume_agent_by(&target.id, TakeoverInitiator::AgentTool) {
                            (snap, None) => snap,
                            (_snap, Some(denial)) => {
                                return Err(denial);
                            }
                        }
                    }
                    "set_mode" => {
                        let raw_mode = params
                            .get("control_mode")
                            .or_else(|| params.get("controlMode"))
                            .or_else(|| params.get("target_mode"))
                            .and_then(Value::as_str)
                            .ok_or_else(|| "set_mode 缺少 control_mode（dry_run / background / drive / guide）".to_owned())?;
                        let parsed = ControlMode::parse(raw_mode).ok_or_else(|| {
                            format!("不支持的 control_mode `{raw_mode}`（可选：dry_run / background / drive / guide）")
                        })?;
                        if target.is_local && target.id != "local" {
                            let _ = arbiter.set_control_mode("local", parsed);
                        }
                        arbiter.set_control_mode(&target.id, parsed)
                    }
                    "emergency_stop" => {
                        let reason = params
                            .get("reason")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        LiveConfirmBroker::global().cancel_all(Some(&target.id), "急停触发");
                        if target.is_local && target.id != "local" {
                            LiveConfirmBroker::global().cancel_all(Some("local"), "急停触发");
                            let _ = arbiter.emergency_stop_by(
                                Some("local"),
                                reason.clone(),
                                TakeoverInitiator::AgentTool,
                            );
                        }
                        let stopped = arbiter.emergency_stop_by(
                            Some(&target.id),
                            reason,
                            TakeoverInitiator::AgentTool,
                        );
                        if target.is_local && !target.is_phone() {
                            let _ = astmora_control::execute_local_action(
                                "desktop.control",
                                &json!({ "mode": "release_inputs" }),
                                true,
                            )
                            .await;
                        }
                        stopped
                            .into_iter()
                            .next()
                            .unwrap_or_else(|| arbiter.snapshot(&target.id))
                    }
                    _ => arbiter.snapshot(&target.id),
                };
                if let Some(ref bus) = self.bus {
                    bus.emit_device_control(json!({
                        "event": "takeover_changed",
                        "device_id": target.id,
                        "name": target.name,
                        "kind": target.kind,
                        "platform": target.host_platform,
                        "is_phone": target.is_phone(),
                        "display": "auto",
                        "display_id": snap.last_ai_display_id,
                        "action": mode,
                        "has_desktop_client": self.hub.has_online_desktop_client(),
                        "controlState": snap.to_control_state_json(),
                    }));
                }
                if rpc_action == "device.control"
                    || target.is_phone()
                    || matches!(mode.as_str(), "set_mode" | "emergency_stop")
                {
                    return Ok(json!({
                        "ok": true,
                        "mode": mode,
                        "controlState": snap.to_control_state_json(),
                    }));
                }
            }
        }

        if rpc_action == "control.guide" {
            let ev = overlay_event_from_params(&target.id, &params, false)?;
            DeviceTakeoverArbiter::global().emit_overlay(ev.clone());
            return Ok(json!({
                "ok": true,
                "overlay": ev,
            }));
        }

        if rpc_action == "control.live_dsl" {
            let text = params
                .get("text")
                .or_else(|| params.get("command"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    params.get("lines").and_then(Value::as_array).map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                })
                .unwrap_or_default();
            let did = params
                .get("display_id")
                .or_else(|| params.get("displayId"))
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0) as i32;
            let pointer = match (
                params.get("x").and_then(Value::as_f64),
                params.get("y").and_then(Value::as_f64),
            ) {
                (Some(px), Some(py)) if px.is_finite() && py.is_finite() => Some((px, py)),
                _ => None,
            };
            let allow_confirm = params
                .get("allow_confirm")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let display_opt = params
                .get("display")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let is_phone = target.is_phone();
            let dev_id = target.id.clone();
            return execute_live_input(
                &dev_id,
                is_phone,
                did,
                &text,
                pointer,
                allow_confirm,
                |sub_action, mut sub_params| {
                    let disp = display_opt.clone();
                    async move {
                        if !is_phone {
                            if let Some(ref d) = disp {
                                if let Some(obj) = sub_params.as_object_mut() {
                                    if !obj.contains_key("display") {
                                        obj.insert("display".to_owned(), Value::String(d.clone()));
                                    }
                                }
                            }
                        }
                        self.invoke_raw_on_device(target, &sub_action, sub_params, timeout_override_ms)
                            .await
                    }
                },
            )
            .await;
        }

        let arbiter = DeviceTakeoverArbiter::global();
        arbiter.check_ai_action_allowed(&target.id, rpc_action)?;

        if is_mutating_control_action(rpc_action)
            && arbiter.snapshot(&target.id).control_mode == ControlMode::DryRun
        {
            let did = params
                .get("display_id")
                .or_else(|| params.get("displayId"))
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0) as i32;
            let preview = preview_overlay_for_rpc(&target.id, did, rpc_action, &params);
            arbiter.emit_overlay(preview.clone());
            return Ok(json!({
                "ok": true,
                "dry_run": true,
                "previewed": true,
                "rpc_action": rpc_action,
                "overlay": preview,
                "params": params,
            }));
        }

        if crate::devices::super_control::is_super_control_action(rpc_action) {
            let is_phone = target.is_phone();
            let dev_id = target.id.as_str();
            let invoke_raw = |sub_action: String, sub_params: Value| async move {
                self.invoke_raw_on_device(target, &sub_action, sub_params, timeout_override_ms)
                    .await
            };
            return match rpc_action {
                "control.observe" => {
                    crate::devices::super_control::run_control_observe(
                        dev_id, is_phone, &params, invoke_raw,
                    )
                    .await
                }
                "control.act" => {
                    crate::devices::super_control::run_control_act(
                        dev_id, is_phone, &params, invoke_raw,
                    )
                    .await
                }
                "control.batch" => {
                    crate::devices::super_control::run_control_batch(
                        dev_id, is_phone, &params, true, invoke_raw,
                    )
                    .await
                }
                "control.macro" => {
                    crate::devices::super_control::run_control_macro(
                        dev_id, is_phone, &params, true, invoke_raw,
                    )
                    .await
                }
                _ => Err(format!("未知 super-control 动作: {rpc_action}")),
            };
        }

        self.invoke_raw_on_device(target, rpc_action, params, timeout_override_ms)
            .await
    }

    async fn invoke_raw_on_device(
        &self,
        target: &ControlDeviceEntry,
        rpc_action: &str,
        mut params: Value,
        timeout_override_ms: Option<u64>,
    ) -> Result<Value, String> {
        if !params.is_object() {
            params = json!({});
        }
        DeviceTakeoverArbiter::global().check_ai_action_allowed(&target.id, rpc_action)?;
        let did = params
            .get("display_id")
            .or_else(|| params.get("displayId"))
            .and_then(Value::as_i64)
            .map(|v| (v as i32).max(0))
            .unwrap_or(0);
        let raw_disp = params
            .get("display")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_owned();
        let explicit_main =
            astmora_control::isolated_x11::is_main_screen_alias(Some(raw_disp.as_str()));
        let snap = DeviceTakeoverArbiter::global().record_ai_activity(&target.id, rpc_action, did);
        let force_local_iso = !explicit_main
            && raw_disp.eq_ignore_ascii_case("auto")
            && target.is_local
            && !target.is_phone()
            && snap.control_mode == crate::devices::takeover::ControlMode::Background
            && astmora_control::isolated_x11::is_any_isolated_active();
        let iso_name = astmora_control::isolated_x11::platform_isolated_display_name();
        let disp: &str = if explicit_main {
            "main"
        } else if force_local_iso {
            iso_name
        } else {
            raw_disp.as_str()
        };
        if force_local_iso
            && (rpc_action == "input.action"
                || rpc_action == "screen.capture"
                || rpc_action.starts_with("desktop.")
                || rpc_action.starts_with("clipboard.")
                || rpc_action == "control.live_dsl"
                || rpc_action == "control.observe"
                || rpc_action == "control.act"
                || rpc_action == "control.batch")
        {
            if let Some(obj) = params.as_object_mut() {
                obj.insert("display".to_owned(), Value::String(iso_name.to_owned()));
            }
        }
        let gesture = build_ai_gesture_event(&target.id, did, rpc_action, &params);
        if let Some(ref g) = gesture {
            DeviceTakeoverArbiter::global().emit_gesture(g.clone());
        }
        if !matches!(rpc_action, "device.info" | "desktop.status" | "virtual.ensure") {
            if let Some(ref bus) = self.bus {
                let mut payload = json!({
                    "event": "ai_activity",
                    "device_id": target.id,
                    "name": target.name,
                    "kind": target.kind,
                    "platform": target.host_platform,
                    "is_phone": target.is_phone(),
                    "display": disp,
                    "display_id": did,
                    "action": rpc_action,
                    "has_desktop_client": self.hub.has_online_desktop_client(),
                    "controlState": snap.to_control_state_json(),
                });
                if let Some(ref g) = gesture {
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert(
                            "gesture".to_owned(),
                            serde_json::to_value(g).unwrap_or(Value::Null),
                        );
                    }
                }
                bus.emit_device_control(payload);
            }
        }

        let default_ms = if target.requires_approval {
            APPROVAL_CONTROL_TIMEOUT_MS
        } else {
            DEFAULT_CONTROL_TIMEOUT_MS
        };
        let timeout = Duration::from_millis(
            timeout_override_ms
                .unwrap_or(default_ms)
                .clamp(1_000, MAX_CONTROL_TIMEOUT_MS),
        );

        if self.hub.device_has_control(&target.id) {
            if let Some(obj) = params.as_object_mut() {
                obj.entry("ai".to_owned()).or_insert_with(|| json!(true));
            }
            let res = self
                .hub
                .call_control_command(&target.id, rpc_action, params, timeout)
                .await?;
            if matches!(rpc_action, "virtual.open" | "headless.run") {
                let new_did = res
                    .get("displayId")
                    .or_else(|| res.get("display_id"))
                    .and_then(Value::as_i64)
                    .map(|v| (v as i32).max(0))
                    .unwrap_or(0);
                if new_did > 0 {
                    let next_snap = DeviceTakeoverArbiter::global().record_ai_activity(
                        &target.id,
                        rpc_action,
                        new_did,
                    );
                    if let Some(ref bus) = self.bus {
                        bus.emit_device_control(json!({
                            "event": "ai_activity",
                            "device_id": target.id,
                            "name": target.name,
                            "kind": target.kind,
                            "platform": target.host_platform,
                            "is_phone": true,
                            "display": "auto",
                            "display_id": new_did,
                            "action": rpc_action,
                            "has_desktop_client": self.hub.has_online_desktop_client(),
                            "controlState": next_snap.to_control_state_json(),
                        }));
                    }
                }
            }
            return Ok(res);
        }

        if target.is_local {
            return astmora_control::execute_local_action(rpc_action, &params, true).await;
        }

        let Some(ref mesh) = self.mesh else {
            return Err(format!(
                "Astmora Mesh 未初始化，无法访问远端设备 `{}`",
                target.id
            ));
        };
        let req = ControlRpcRequest {
            action: rpc_action.to_owned(),
            params: params.clone(),
            ai: true,
        };
        let resp = mesh.invoke_control_rpc(&target.id, req, timeout).await?;
        if !resp.ok {
            let err_msg = resp
                .error
                .unwrap_or_else(|| format!("执行 {rpc_action} 失败"));
            let fallback_rpc = if err_msg.contains("暂不支持") {
                match rpc_action {
                    "ui.screen" => Some("screen.capture"),
                    "ui.action" => Some("input.action"),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(fb) = fallback_rpc {
                let fb_req = ControlRpcRequest {
                    action: fb.to_owned(),
                    params,
                    ai: true,
                };
                let fb_resp = mesh.invoke_control_rpc(&target.id, fb_req, timeout).await?;
                if fb_resp.ok {
                    return Ok(fb_resp.result);
                }
                return Err(fb_resp
                    .error
                    .unwrap_or_else(|| format!("执行 {fb} 失败")));
            }
            return Err(err_msg);
        }
        Ok(resp.result)
    }

    async fn exec_device_control(
        &self,
        ctx: &ToolContext,
        args: &Value,
    ) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if action.is_empty() {
            return ToolExecutionOutput::err(
                "`device_control` 缺少必填参数 `action`（可选：list / status / screen / ui_snapshot / action / open_url / open_app / steps / virtual / desktop_control / clipboard / system / invoke）",
            );
        }

        let timeout_ms = args.get("timeout_ms").and_then(Value::as_u64);

        if action == "list" {
            let refresh = args
                .get("refresh")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let devices = self.collect_devices(refresh).await;
            let items: Vec<Value> = devices.iter().map(ControlDeviceEntry::to_json).collect();
            return ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "count": items.len(),
                "origin_device": ctx.origin_device,
                "devices": items,
            }));
        }

        let inferred_kind = infer_preferred_kind(action, args);
        let target = match self
            .resolve_target_device(args, inferred_kind, ctx.origin_device.as_ref())
            .await
        {
            Ok(dev) => dev,
            Err(err) => return ToolExecutionOutput::err(err),
        };

        // 前置守卫：`steps` / `system` 仅 Android 手机可用。显式 `device_id`（如 `local`）会直接
        // 命中 `resolve_target_device` 的早返回、绕过上面的 `preferred_kind` 推断，若不在此拦截会
        // 一路走到 `build_rpc_invocation` 才抛错，且原错误文案不含可执行指引，导致 agent 反复重试。
        if matches!(action, "steps" | "system") && !target.is_phone() {
            return ToolExecutionOutput::err(format!(
                "device_control `{action}` 仅适用于 Android 手机设备；当前 device_id='{}' 的 kind='{}'（name='{}'）。\
请改用 Android 手机设备的 device_id（可先 `device_control(action=\"list\")` 查看可用手机），\
或省略 device_id 让工具自动匹配在线 Android 手机，或改用非 `{action}` 动作。",
                target.id, target.kind, target.name
            ));
        }

        let (rpc_action, mut rpc_params, omit_image) = match build_rpc_invocation(&target, action, args)
        {
            Ok(spec) => spec,
            Err(err) => return ToolExecutionOutput::err(err),
        };

        // Fixed dual-screen policy for ALL agents on local Linux (`ISO-X11`) & Windows (`ISO-WIN`):
        // Always reuse the persistent OS isolated desktop by default unless the caller
        // explicitly asked for `main` / `主屏` / `主屏幕` (or a specific physical monitor).
        if target.is_local
            && !target.is_phone()
            && (astmora_control::isolated_x11::is_any_isolated_active()
                || astmora_control::isolated_x11::is_background_isolated_preferred()
                || astmora_control::isolated_win::is_supported())
            && matches!(
                rpc_action.as_str(),
                "control.observe"
                    | "control.act"
                    | "control.batch"
                    | "control.live_dsl"
                    | "screen.capture"
                    | "input.action"
                    | "desktop.open_url"
                    | "desktop.open_app"
                    | "desktop.ui"
                    | "desktop.ui_action"
                    | "clipboard.get"
                    | "clipboard.set"
            )
        {
            let explicit_disp = rpc_params
                .get("display")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
            if explicit_disp.is_none() {
                if let Some(obj) = rpc_params.as_object_mut() {
                    obj.insert(
                        "display".to_owned(),
                        Value::String(
                            astmora_control::isolated_x11::platform_isolated_display_name()
                                .to_owned(),
                        ),
                    );
                }
            }
        }

        match self
            .invoke_on_device(&target, &rpc_action, rpc_params, timeout_ms)
            .await
        {
            Ok(mut result) => {
                let images = extract_screen_images(&mut result, omit_image);
                let payload = json!({
                    "ok": true,
                    "device": {
                        "id": target.id,
                        "invoke_id": target.invoke_id(),
                        "name": target.name,
                        "kind": target.kind,
                        "host_platform": target.host_platform,
                        // fb_f1820217a650 ③: observe/screen self-verification — surface the
                        // exact target so callers can prove they captured the right screen.
                        "transport": target.transport,
                        "is_local": target.is_local,
                    },
                    "rpc_action": rpc_action,
                    "result": result,
                });
                let mut out = ToolExecutionOutput::ok_json(payload);
                out.images = images;
                out
            }
            Err(err) => ToolExecutionOutput::err(format!(
                "device_control `{action}` ({rpc_action}) on {} (`{}`) failed: {err}",
                target.name, target.id
            )),
        }
    }
}

fn infer_preferred_kind(action: &str, args: &Value) -> Option<&'static str> {
    match action {
        "steps" | "system" => Some("phone"),
        "desktop_control" => Some("desktop"),
        "virtual" => {
            let op = args
                .get("op")
                .or_else(|| args.get("virtual_op"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            match op.as_str() {
                "open" | "list" | "show" | "close" | "resize" | "mute" => Some("phone"),
                "status" | "apply" => Some("desktop"),
                _ => None,
            }
        }
        _ => {
            if args.get("display_id").is_some()
                || args.get("displayId").is_some()
                || args.get("operation").is_some()
            {
                Some("phone")
            } else {
                None
            }
        }
    }
}

fn merge_extra_params(args: &Value, keys: &[&str]) -> Map<String, Value> {
    let mut map = args
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(root) = args.as_object() {
        for &key in keys {
            if !map.contains_key(key) {
                if let Some(val) = root.get(key) {
                    if !val.is_null() {
                        map.insert(key.to_owned(), val.clone());
                    }
                }
            }
        }
    }
    map
}

fn build_rpc_invocation(
    target: &ControlDeviceEntry,
    action: &str,
    args: &Value,
) -> Result<(String, Value, bool), String> {
    let omit_image = args
        .get("omit_image")
        .or_else(|| args.get("omitImage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    match action {
        "observe" => {
            let map = merge_extra_params(
                args,
                &[
                    "display",
                    "display_id",
                    "displayId",
                    "som",
                    "grid",
                    "crop",
                    "max_edge",
                    "quality",
                    "max_marks",
                    "omit_image",
                ],
            );
            Ok(("control.observe".to_owned(), Value::Object(map), omit_image))
        }
        "act" => {
            let map = merge_extra_params(
                args,
                &[
                    "display",
                    "display_id",
                    "displayId",
                    "mark",
                    "mark_id",
                    "op",
                    "operation",
                    "x",
                    "y",
                    "x1",
                    "y1",
                    "x2",
                    "y2",
                    "text",
                    "key",
                    "keys",
                    "submit",
                    "dy",
                    "direction",
                    "duration_ms",
                    "verify",
                    "settle_ms",
                    "return_image",
                    "max_edge",
                ],
            );
            Ok(("control.act".to_owned(), Value::Object(map), omit_image))
        }
        "batch" => {
            let map = merge_extra_params(
                args,
                &[
                    "display",
                    "display_id",
                    "displayId",
                    "steps",
                    "stop_on_error",
                    "final_observe",
                    "som_after",
                    "max_edge",
                    "omit_image",
                ],
            );
            Ok(("control.batch".to_owned(), Value::Object(map), omit_image))
        }
        "macro" => {
            let map = merge_extra_params(
                args,
                &[
                    "mode",
                    "name",
                    "description",
                    "steps",
                    "vars",
                    "display",
                    "display_id",
                    "displayId",
                    "final_observe",
                    "som_after",
                ],
            );
            Ok(("control.macro".to_owned(), Value::Object(map), omit_image))
        }
        "status" => {
            let rpc = if target.is_phone() {
                "device.status"
            } else {
                "desktop.status"
            };
            Ok((rpc.to_owned(), json!({}), true))
        }
        "screen" => {
            let mut map = merge_extra_params(
                args,
                &[
                    "display",
                    "display_id",
                    "displayId",
                    "max_long_edge",
                    "maxLongEdge",
                    "quality",
                    "omit_image",
                    "omitImage",
                    "with_targets",
                    "withTargets",
                    "line_limit",
                ],
            );
            if target.is_phone() {
                let use_ocr = args.get("ocr").and_then(Value::as_bool).unwrap_or(true);
                let rpc = if use_ocr {
                    "ui.screen"
                } else {
                    "screen.capture"
                };
                if omit_image {
                    map.insert("omit_image".to_owned(), json!(true));
                    map.insert("omitImage".to_owned(), json!(true));
                }
                Ok((rpc.to_owned(), Value::Object(map), omit_image))
            } else {
                map.entry("max_long_edge".to_owned())
                    .or_insert_with(|| json!(1600));
                map.entry("quality".to_owned()).or_insert_with(|| json!(78));
                Ok(("screen.capture".to_owned(), Value::Object(map), omit_image))
            }
        }
        "ui_snapshot" => {
            let map = merge_extra_params(
                args,
                &[
                    "display",
                    "display_id",
                    "displayId",
                    "limit",
                    "max_depth",
                    "max_nodes",
                    "window",
                ],
            );
            let rpc = if target.is_phone() {
                "ui.snapshot"
            } else {
                "desktop.ui"
            };
            Ok((rpc.to_owned(), Value::Object(map), true))
        }
        "action" => {
            if target.is_phone() {
                let map = merge_extra_params(
                    args,
                    &[
                        "operation",
                        "op",
                        "target",
                        "shortId",
                        "short_id",
                        "text",
                        "x",
                        "y",
                        "x1",
                        "y1",
                        "x2",
                        "y2",
                        "duration_ms",
                        "durationMs",
                        "direction",
                        "key",
                        "clear",
                        "submit",
                        "long_press",
                        "longPress",
                        "display_id",
                        "displayId",
                    ],
                );
                if map.is_empty() {
                    return Err("手机 `action` 缺少操作参数（例如 `operation: \"click\"|\"tap\"|\"type\"|\"scroll\"|\"swipe\"|\"key\"`）".to_owned());
                }
                Ok(("ui.action".to_owned(), Value::Object(map), true))
            } else {
                let use_uia = args.get("uia").and_then(Value::as_bool).unwrap_or(false);
                if use_uia {
                    let map = merge_extra_params(
                        args,
                        &[
                            "operation",
                            "op",
                            "target",
                            "id",
                            "name",
                            "text",
                            "value",
                            "submit",
                            "display",
                        ],
                    );
                    Ok(("desktop.ui_action".to_owned(), Value::Object(map), true))
                } else {
                    let mut map = merge_extra_params(
                        args,
                        &[
                            "input_kind",
                            "op",
                            "x",
                            "y",
                            "x2",
                            "y2",
                            "button",
                            "dx",
                            "dy",
                            "key",
                            "keys",
                            "text",
                            "submit",
                            "display",
                            "force",
                        ],
                    );
                    if let Some(ik) = map.remove("input_kind") {
                        map.entry("kind".to_owned()).or_insert(ik);
                    }
                    if let Some(op) = map.remove("op") {
                        map.entry("action".to_owned()).or_insert(op);
                    }
                    if map.is_empty() {
                        return Err("电脑 `action` 缺少输入参数（例如 `input_kind: \"mouse\"|\"key\"|\"hotkey\"|\"text\"` 与坐标/按键/文本）".to_owned());
                    }
                    Ok(("input.action".to_owned(), Value::Object(map), true))
                }
            }
        }
        "steps" => {
            if !target.is_phone() {
                return Err("`steps` 批量自动化仅支持 Android 手机设备".to_owned());
            }
            let map = merge_extra_params(args, &["steps", "display_id", "displayId"]);
            if !map.contains_key("steps") {
                return Err("`steps` 缺少必填数组参数 `steps`".to_owned());
            }
            Ok(("ui.steps".to_owned(), Value::Object(map), true))
        }
        "virtual" => {
            let op = args
                .get("op")
                .or_else(|| args.get("virtual_op"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_else(|| {
                    if target.is_phone() {
                        "list".to_owned()
                    } else {
                        "status".to_owned()
                    }
                });
            if target.is_phone() {
                let rpc = match op.as_str() {
                    "list" => "virtual.list",
                    "open" => "virtual.open",
                    "show" => "virtual.show",
                    "close" => "virtual.close",
                    "resize" => "virtual.resize",
                    "mute" => "virtual.mute",
                    other => {
                        return Err(format!(
                            "手机虚拟屏不支持 op=`{other}`（可选：list / open / show / close / resize / mute）"
                        ))
                    }
                };
                let map = merge_extra_params(
                    args,
                    &[
                        "app",
                        "pkg",
                        "package",
                        "display_id",
                        "displayId",
                        "width",
                        "height",
                        "dpi",
                        "muted",
                        "mute",
                    ],
                );
                Ok((rpc.to_owned(), Value::Object(map), true))
            } else {
                let rpc = match op.as_str() {
                    "status" | "list" => "display.virtual.status",
                    "apply" | "open" | "close" | "resize" => "display.virtual.apply",
                    "install" | "repair" => "display.virtual.install",
                    "uninstall" => "display.virtual.uninstall",
                    "windows" => "desktop.windows",
                    "shuttle" | "move_window" => "desktop.window.shuttle",
                    other => {
                        return Err(format!(
                            "桌面虚拟屏不支持 op=`{other}`（可选：status / apply / install / uninstall / windows / shuttle）"
                        ))
                    }
                };
                let map = merge_extra_params(
                    args,
                    &[
                        "mode",
                        "count",
                        "width",
                        "height",
                        "scale_percent",
                        "target_width",
                        "target_height",
                        "id",
                        "app",
                        "title",
                        "query",
                        "target",
                        "output",
                        "display",
                        "noFocus",
                        "no_focus",
                    ],
                );
                Ok((rpc.to_owned(), Value::Object(map), true))
            }
        }
        "desktop_control" => {
            let map = merge_extra_params(
                args,
                &[
                    "mode",
                    "control_mode",
                    "controlMode",
                    "target_mode",
                    "display",
                    "reason",
                ],
            );
            let rpc = if target.is_phone() {
                "device.control"
            } else {
                "desktop.control"
            };
            Ok((rpc.to_owned(), Value::Object(map), true))
        }
        "guide" => {
            let map = merge_extra_params(
                args,
                &[
                    "kind",
                    "op",
                    "x",
                    "y",
                    "x1",
                    "y1",
                    "x2",
                    "y2",
                    "radius",
                    "r",
                    "width",
                    "w",
                    "height",
                    "h",
                    "normalized",
                    "label",
                    "color",
                    "ttl_ms",
                    "ttlMs",
                    "display_id",
                    "displayId",
                ],
            );
            Ok(("control.guide".to_owned(), Value::Object(map), true))
        }
        "live_dsl" => {
            let map = merge_extra_params(
                args,
                &[
                    "text",
                    "command",
                    "lines",
                    "display_id",
                    "displayId",
                    "x",
                    "y",
                    "allow_confirm",
                ],
            );
            Ok(("control.live_dsl".to_owned(), Value::Object(map), true))
        }
        "open_url" => {
            let url = args
                .get("url")
                .or_else(|| args.get("params").and_then(|p| p.get("url")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`open_url` 缺少必填参数 `url`（如 `https://example.com`）".to_owned())?;
            let mut map = merge_extra_params(args, &["display"]);
            map.insert("url".to_owned(), Value::String(url.to_owned()));
            if target.is_phone() {
                Ok(("url.open".to_owned(), Value::Object(map), true))
            } else {
                Ok(("desktop.open_url".to_owned(), Value::Object(map), true))
            }
        }
        "open_app" => {
            let app = args
                .get("app")
                .or_else(|| args.get("name"))
                .or_else(|| args.get("target"))
                .or_else(|| args.get("params").and_then(|p| p.get("app")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`open_app` 缺少必填参数 `app`（如 `微信` 或 `chrome`）".to_owned())?;
            let mut map = merge_extra_params(args, &["display"]);
            map.insert("app".to_owned(), Value::String(app.to_owned()));
            if target.is_phone() {
                Ok(("app.open".to_owned(), Value::Object(map), true))
            } else {
                Ok(("desktop.open_app".to_owned(), Value::Object(map), true))
            }
        }
        "clipboard" => {
            let text = args
                .get("text")
                .or_else(|| args.get("params").and_then(|p| p.get("text")))
                .and_then(Value::as_str);
            let mut map = merge_extra_params(args, &["display"]);
            if let Some(t) = text {
                map.insert("text".to_owned(), Value::String(t.to_owned()));
                Ok(("clipboard.set".to_owned(), Value::Object(map), true))
            } else {
                Ok(("clipboard.get".to_owned(), Value::Object(map), true))
            }
        }
        "system" => {
            if !target.is_phone() {
                return Err("`system` 系统快捷动作目前仅适用于 Android 手机设备".to_owned());
            }
            let op = args
                .get("op")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .ok_or_else(|| {
                    "`system` 缺少 `op` 参数（可选：boost / apps / app_open / url_open / volume / brightness / torch / alarm / timer / reminder / notify）".to_owned()
                })?;
            let rpc = match op.as_str() {
                "boost" | "shell.boost" => "shell.boost",
                "apps" | "list_apps" | "android.apps" => "android.apps",
                "app_open" | "app.open" => "app.open",
                "url_open" | "url.open" => "url.open",
                "volume" | "volume.set" => "volume.set",
                "brightness" | "brightness.set" => "brightness.set",
                "torch" | "torch.set" => "torch.set",
                "alarm" | "alarm.set" => "alarm.set",
                "timer" | "timer.set" => "timer.set",
                "reminder" | "reminder.set" => "reminder.set",
                "notify" | "notification.post" => "notification.post",
                other => {
                    return Err(format!(
                        "手机 `system` 不支持 op=`{other}`（可选：boost / apps / app_open / url_open / volume / brightness / torch / alarm / timer / reminder / notify）"
                    ))
                }
            };
            let map = merge_extra_params(
                args,
                &[
                    "app", "pkg", "package", "name", "url", "level", "value", "percent", "stream",
                    "enabled", "on", "hour", "minute", "seconds", "message", "title", "body",
                    "time",
                ],
            );
            Ok((rpc.to_owned(), Value::Object(map), true))
        }
        "invoke" => {
            let rpc = args
                .get("rpc_action")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`invoke` 缺少必填参数 `rpc_action`".to_owned())?;
            let params = args
                .get("params")
                .cloned()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            Ok((rpc.to_owned(), params, omit_image))
        }
        other => Err(format!(
            "`device_control` 不支持的 action=`{other}`（可选：list / status / screen / ui_snapshot / action / steps / virtual / desktop_control / clipboard / system / invoke）"
        )),
    }
}

fn extract_screen_images(result: &mut Value, omit_image: bool) -> Vec<ImageAttachment> {
    let Some(obj) = result.as_object_mut() else {
        return Vec::new();
    };
    let b64 = obj
        .remove("image_b64")
        .and_then(|v| v.as_str().map(str::to_owned))
        .or_else(|| {
            obj.remove("imageBase64")
                .and_then(|v| v.as_str().map(str::to_owned))
        });
    // Ensure the other alias is also removed if both were present.
    obj.remove("imageBase64");

    let Some(data_base64) = b64.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    if omit_image {
        obj.insert("image_attached".to_owned(), json!(false));
        return Vec::new();
    }
    let mime_type = obj
        .get("mime")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("image/"))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if data_base64.starts_with("iVBORw0KGgo") {
                "image/png".to_owned()
            } else {
                "image/jpeg".to_owned()
            }
        });
    obj.insert("image_attached".to_owned(), json!(true));
    vec![ImageAttachment {
        mime_type,
        data_base64,
    }]
}

#[async_trait]
impl ToolProvider for DeviceControlToolProvider {
    fn id(&self) -> &str {
        DEVICE_CONTROL_TOOL_PROVIDER_ID
    }

    fn tools_for_session(&self, _agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        if !matches!(kind, SessionKind::Main | SessionKind::Fork) {
            return Vec::new();
        }
        vec![device_control_tool_def()]
    }

    fn hub_tool_scope(&self, name: &str) -> Option<HubToolScope> {
        if name == DEVICE_CONTROL_TOOL_NAME {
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
        if name == DEVICE_CONTROL_TOOL_NAME {
            Some(astmora_core::runtime::ToolActivationPolicy::DeferredGroup {
                group: "device",
                network_gated: false,
            })
        } else {
            None
        }
    }

    fn classify_safety(&self, name: &str, arguments: &Value) -> ToolSafetyClass {
        if name != DEVICE_CONTROL_TOOL_NAME {
            return ToolSafetyClass::ExclusiveSerial;
        }
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("");
        match action {
            "list" | "status" | "screen" | "ui_snapshot" | "guide" => {
                ToolSafetyClass::ReadOnlySpeculative
            }
            "clipboard" if arguments.get("text").is_none() => ToolSafetyClass::ReadOnlySpeculative,
            "virtual" => {
                let op = arguments
                    .get("op")
                    .or_else(|| arguments.get("virtual_op"))
                    .and_then(Value::as_str)
                    .unwrap_or("list");
                if matches!(op, "list" | "status") {
                    ToolSafetyClass::ReadOnlySpeculative
                } else {
                    ToolSafetyClass::ExclusiveSerial
                }
            }
            "system" => {
                let op = arguments.get("op").and_then(Value::as_str).unwrap_or("");
                if matches!(op, "apps" | "list_apps" | "android.apps") {
                    ToolSafetyClass::ReadOnlySpeculative
                } else {
                    ToolSafetyClass::ExclusiveSerial
                }
            }
            _ => ToolSafetyClass::ExclusiveSerial,
        }
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        if name != DEVICE_CONTROL_TOOL_NAME {
            return None;
        }
        Some(self.exec_device_control(ctx, arguments).await)
    }
}

pub fn device_control_tool_def() -> ToolDefinition {
    let mut parameters = json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": [
                    "list",
                    "observe",
                    "act",
                    "batch",
                    "macro",
                    "guide",
                    "live_dsl",
                    "status",
                    "screen",
                    "ui_snapshot",
                    "action",
                    "open_url",
                    "open_app",
                    "steps",
                    "virtual",
                    "desktop_control",
                    "clipboard",
                    "system",
                    "invoke"
                ],
                "description": "Operation to run: PREFERRED FAST PATH: `observe` (parallel screenshot + UI tree + Set-of-Mark `#1..#N` overlay / coordinate grid / zoom-in `crop`), `act` (click by `mark` or op + auto-settle + frame-diff `changed` verification in one turn), `batch` (atomic multi-step execution in ONE round trip with per-step human-takeover guard and single final capture), `macro` (save/list/run reusable parameterized workflows), `guide` (draw point/circle/arrow/highlight/clear annotations on the live overlay without touching input), `live_dsl` (execute 0ms instant commands or line-by-line Live DSL), `open_url` (open an http/https URL in the user's real OS browser on the originating desktop/phone), `open_app` (launch a desktop application by name on Windows/Linux/macOS or an Android app on phone). Also supports `list`, `status`, `screen`, `ui_snapshot`, `action`, `steps`, `virtual`, `desktop_control`, `clipboard`, `system`, `invoke`. NOTE (signal reliability): the `verify.changed` / `verify.diff_percent` / Android `effect` fields are auxiliary reference signals ONLY — hover repaints, late animations, or a11y-tree-blind views can make them disagree with the real screen. For write-side actions prefer the verification chain: action → status readback (`foregroundPackage`, focus window, `windows_delta`) → `observe` screenshot cross-check. `verify.change_kind` grades pixel changes as `activation` (real change), `hover` (control reacted but likely NOT activated — consider `double_click`), or `none`."
            },
            "device_id": {
                "type": "string",
                "description": "Target device ID, device name, or `local`. Optional: defaults to the originating client device where the user sent the message (falling back to sole online phone for phone actions or local host desktop)."
            },
            "kind": {
                "type": "string",
                "enum": ["desktop", "phone"],
                "description": "Optional device type hint when `device_id` is omitted."
            },
            "op": {
                "type": "string",
                "description": "Sub-operation for `virtual` (phone: list|open|show|close|resize|mute; desktop: status|apply|windows|shuttle — use `shuttle` with `app` and `target`=`virtual`|`main` to move an open desktop app zero-restart between main screen and virtual display), `system` (boost|apps|app_open|url_open|volume|brightness|torch|alarm|timer|reminder|notify), or mouse sub-action (move|click|double_click|down|up|drag|scroll)."
            },
            "input_kind": {
                "type": "string",
                "enum": ["mouse", "key", "hotkey", "text", "scroll"],
                "description": "Desktop input category for `action` (when not using `uia: true`)."
            },
            "uia": {
                "type": "boolean",
                "description": "Windows desktop only: set true with `action` to run semantic `desktop.ui_action` instead of raw coordinates."
            },
            "operation": {
                "type": "string",
                "description": "Android `ui.action` operation (click|tap|long_press|swipe|scroll|type|key|back|home|recents)."
            },
            "target": {
                "type": "string",
                "description": "Semantic target shortId (e.g. `n12`) or visible text for click/type."
            },
            "text": {
                "type": "string",
                "description": "Text to type, search, or copy to clipboard."
            },
            "key": {
                "type": "string",
                "description": "Key or hotkey name (e.g. `Return`, `ctrl+s`, `back`, `home`)."
            },
            "x": { "type": "integer", "description": "X coordinate in screen pixels." },
            "y": { "type": "integer", "description": "Y coordinate in screen pixels." },
            "x1": { "type": "integer" },
            "y1": { "type": "integer" },
            "x2": { "type": "integer" },
            "y2": { "type": "integer" },
            "button": { "type": "string", "description": "Mouse button: left|right|middle." },
            "direction": { "type": "string", "description": "Scroll direction: up|down|left|right." },
            "dy": { "type": "integer", "description": "Desktop wheel scroll delta." },
            "submit": { "type": "boolean", "description": "Press Enter/Submit after typing." },
            "clear": {
                "type": "boolean",
                "description": "Clear input field before typing on Android. Recommended `true` for web-page search inputs (e.g. Chrome page content search boxes): without it, typed text may concatenate with existing field content. Coordinate `x`/`y` (or `target`) is required for the focus-hit typing path; otherwise the legacy focused/BFS fallback applies (fb_dfc14c7373a6)."
            },
            "display": {
                "type": "string",
                "description": "Desktop screen target (fixed dual-screen model on Linux & Windows): `@virtual` / `隔离屏` (`ISO-X11` on Linux, `ISO-WIN` on Windows — DEFAULT for all agents, zero-mouse-hijack persistent isolated desktop) vs `main` (or `主屏幕` — user's real physical main screen, use ONLY when user explicitly asks to operate their main screen)."
            },
            "display_id": { "type": "integer", "description": "Android displayId (0=main screen, >0=virtual display)." },
            "omit_image": { "type": "boolean", "description": "Set true on `screen` to return only OCR/UI targets without image bytes." },
            "ocr": { "type": "boolean", "description": "Android `screen`: run offline ML Kit OCR + UI alignment (default true)." },
            "max_long_edge": { "type": "integer", "description": "Screenshot resize cap in pixels." },
            "quality": { "type": "integer", "description": "JPEG quality (30..95)." },
            "limit": { "type": "integer", "description": "Max UI nodes for `ui_snapshot`." },
            "app": { "type": "string", "description": "Desktop app display/binary name (for `open_app`, e.g. `微信`, `chrome`) or Android app name / package name (for `virtual` open/show/close or `system` app_open)." },
            "url": { "type": "string", "description": "URL to open in the target device's browser (`open_url` on desktop/phone, or `system` op=`url_open` on Android)." },
            "mode": { "type": "string", "description": "Mode for `desktop_control` (status|human_takeover|resume_agent|select_display|release_inputs|display_restore|set_mode|emergency_stop) or desktop `virtual` apply (off|extend|exclusive). `release_inputs` releases held input devices ONLY (zero display-topology side effects); `display_restore` explicitly resets the agent display selection to primary." },
            "steps": {
                "type": "array",
                "items": { "type": "object" },
                "description": "Ordered step objects for Android `steps` batch execution."
            },
            "rpc_action": {
                "type": "string",
                "description": "Raw native control RPC action name when `action='invoke'`."
            },
            "params": {
                "type": "object",
                "description": "Additional raw parameters merged into the underlying native control RPC."
            },
            "refresh": { "type": "boolean", "description": "Force-refresh Mesh peer discovery on `list`." },
            "timeout_ms": { "type": "integer", "description": "Optional per-call timeout in milliseconds (1000..120000)." }
        },
        "required": ["action"]
    });
    if let Some(props) = parameters["properties"].as_object_mut() {
        props.insert(
            "control_mode".to_owned(),
            json!({
                "type": "string",
                "enum": ["dry_run", "background", "drive", "guide"],
                "description": "Target control mode when calling `desktop_control` with `mode=\"set_mode\"`."
            }),
        );
        props.insert(
            "label".to_owned(),
            json!({ "type": "string", "description": "Label text for `guide` overlay primitives." }),
        );
        props.insert(
            "radius".to_owned(),
            json!({ "type": "number", "description": "Radius for `guide` circle primitive." }),
        );
        props.insert(
            "width".to_owned(),
            json!({ "type": "number", "description": "Width for `guide` highlight primitive." }),
        );
        props.insert(
            "height".to_owned(),
            json!({ "type": "number", "description": "Height for `guide` highlight primitive." }),
        );
        props.insert(
            "color".to_owned(),
            json!({ "type": "string", "description": "Hex color for `guide` overlay primitive." }),
        );
        props.insert(
            "allow_confirm".to_owned(),
            json!({ "type": "boolean", "description": "Allow waiting for interactive Confirm Pill during `live_dsl`." }),
        );
    }
    ToolDefinition {
        name: DEVICE_CONTROL_TOOL_NAME.into(),
        description: "Native Astmora cross-device control for local/Mesh desktops (Windows/Linux/macOS) and connected Android phones — zero external CLI required. Supports device discovery, screen capture (auto-attaches images + offline Android ML Kit OCR & UI targets), UI tree snapshots, mouse/keyboard/Windows UIA/Android touch actions, batch steps, isolated Android virtual displays, desktop virtual displays, clipboard, and phone system utilities. Safety: ALWAYS respect desktop human takeover; on Android prefer isolated `virtual` displays (`virtual` op=`open`) for single-app tasks when `shellPrivileged: true`; NEVER auto-confirm payments, transfers, passwords, biometrics, CAPTCHAs, or destructive deletions — pause and ask the user to take over.".into(),
        parameters,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::DeviceCapabilities;
    use tokio::sync::mpsc;

    /// fb_f1820217a650 ①: an agent-side call without `device_id` (origin_device = None)
    /// must NOT silently fall back to the local desktop; it errors and lists devices
    /// with usable invoke ids.
    #[tokio::test]
    async fn observe_without_device_id_and_origin_errors_with_device_list() {
        let hub = DeviceHub::in_memory().unwrap();
        let (tx, _rx) = mpsc::unbounded_channel::<String>();
        let _guard = hub
            .register_connection_with_caps(
                "android-native-test1",
                "mobile",
                Some("android"),
                Some("Pixel 9"),
                Some("127.0.0.1"),
                DeviceCapabilities {
                    hands: false,
                    control: true,
                    full_disk: false,
                    os: Some("android".into()),
                    workspace: None,
                    acp_agents: Vec::new(),
                    mesh_node_id: None,
                    interactive: true,
                    focused: false,
                    visible: true,
                },
                tx,
            )
            .expect("connect mock android device");
        let provider = DeviceControlToolProvider::new(hub, None);
        let out = provider
            .exec_device_control(&dummy_ctx(), &json!({ "action": "screen" }))
            .await;
        assert!(
            !out.ok,
            "observe without device_id must error, got: {}",
            out.content
        );
        let err = out.content;
        assert!(
            err.contains("device_id") && err.contains("invoke_id=`android-native-test1`"),
            "err={err}"
        );
        assert!(
            err.contains("本机桌面") && err.contains("Pixel 9"),
            "err={err}"
        );
    }

    /// fb_f1820217a650 ②: `list` output carries `invoke_id` on every entry.
    #[tokio::test]
    async fn list_output_includes_invokable_device_ids() {
        let hub = DeviceHub::in_memory().unwrap();
        let provider = DeviceControlToolProvider::new(hub, None);
        let out = provider
            .exec_device_control(&dummy_ctx(), &json!({ "action": "list" }))
            .await;
        assert!(out.ok, "list failed: {}", out.content);
        let payload: Value = serde_json::from_str(&out.content).unwrap();
        let devices = payload
            .get("devices")
            .and_then(Value::as_array)
            .expect("devices array");
        assert!(!devices.is_empty());
        for d in devices {
            assert_eq!(
                d.get("invoke_id").and_then(Value::as_str),
                d.get("id").and_then(Value::as_str),
                "invoke_id must mirror id on {d}"
            );
        }
    }

    fn dummy_ctx() -> ToolContext {
        ToolContext {
            agent: AgentConfig::default_hub(),
            session_id: "main".into(),
            session_kind: SessionKind::Main,
            base_cwd: std::path::PathBuf::from("."),
            workspace_root: std::path::PathBuf::from("."),
            origin_device: None,
        }
    }

    #[test]
    fn scope_and_safety_classification() {
        let hub = DeviceHub::in_memory().unwrap();
        let provider = DeviceControlToolProvider::new(hub, None);
        assert_eq!(
            provider.hub_tool_scope(DEVICE_CONTROL_TOOL_NAME),
            Some(HubToolScope::FORK_ACTION | HubToolScope::FORK_GENERAL)
        );
        assert_eq!(provider.hub_tool_scope("other_tool"), None);

        assert_eq!(
            provider.classify_safety(DEVICE_CONTROL_TOOL_NAME, &json!({"action": "list"})),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            provider.classify_safety(DEVICE_CONTROL_TOOL_NAME, &json!({"action": "screen"})),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            provider.classify_safety(DEVICE_CONTROL_TOOL_NAME, &json!({"action": "clipboard"})),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            provider.classify_safety(
                DEVICE_CONTROL_TOOL_NAME,
                &json!({"action": "clipboard", "text": "hello"})
            ),
            ToolSafetyClass::ExclusiveSerial
        );
        assert_eq!(
            provider.classify_safety(
                DEVICE_CONTROL_TOOL_NAME,
                &json!({"action": "action", "operation": "click", "target": "n1"})
            ),
            ToolSafetyClass::ExclusiveSerial
        );
    }

    #[tokio::test]
    async fn lists_local_and_android_ws_devices_and_dispatches_screen_with_image_extraction() {
        let hub = DeviceHub::in_memory().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let _guard = hub
            .register_connection_with_caps(
                "android-test-1",
                "mobile",
                Some("android"),
                Some("Pixel 9"),
                Some("127.0.0.1"),
                DeviceCapabilities {
                    hands: false,
                    control: true,
                    full_disk: false,
                    os: Some("android".into()),
                    workspace: None,
                    acp_agents: Vec::new(),
                    mesh_node_id: None,
                    interactive: true,
                    focused: false,
                    visible: true,
                },
                tx,
            )
            .expect("connect mock android device");

        let provider = DeviceControlToolProvider::new(hub.clone(), None);
        let ctx = dummy_ctx();

        // 1. `list` should return both local desktop and online Android phone.
        let list_out = provider
            .execute(&ctx, DEVICE_CONTROL_TOOL_NAME, &json!({"action": "list"}))
            .await
            .expect("handled");
        assert!(list_out.ok, "list failed: {}", list_out.content);
        let list_val: Value = serde_json::from_str(&list_out.content).unwrap();
        let devices = list_val["devices"].as_array().unwrap();
        assert!(devices.iter().any(|d| d["is_local"] == true));
        assert!(devices
            .iter()
            .any(|d| d["id"] == "android-test-1" && d["kind"] == "phone" && d["name"] == "Pixel 9"));

        // 2. Auto-resolve sole online phone when `kind: "phone"` and extract JPEG attachment.
        let responder_hub = hub.clone();
        let responder = tokio::spawn(async move {
            let raw = rx.recv().await.expect("receive device_command frame");
            let frame: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(frame["type"], "device_command");
            assert_eq!(frame["command"], "ui.screen");
            assert_eq!(frame["arguments"]["ai"], true);
            assert_eq!(frame["arguments"]["display_id"], 2);
            let req_id = frame["requestId"].as_str().unwrap();
            responder_hub.resolve_command_result(
                req_id,
                true,
                json!({
                    "ok": true,
                    "displayId": 2,
                    "screenWidth": 1080,
                    "screenHeight": 2400,
                    "mime": "image/jpeg",
                    "image_b64": "/9j/4AAQSkZJRgABAQ==",
                    "lines": [{"text": "搜索"}],
                    "targets": [{"shortId": "n1", "text": "搜索"}]
                }),
            );
        });

        let screen_out = provider
            .execute(
                &ctx,
                DEVICE_CONTROL_TOOL_NAME,
                &json!({"action": "screen", "display_id": 2}),
            )
            .await
            .expect("handled");
        responder.await.unwrap();

        assert!(screen_out.ok, "screen failed: {}", screen_out.content);
        assert_eq!(screen_out.images.len(), 1);
        assert_eq!(screen_out.images[0].mime_type, "image/jpeg");
        assert_eq!(screen_out.images[0].data_base64, "/9j/4AAQSkZJRgABAQ==");
        let parsed: Value = serde_json::from_str(&screen_out.content).unwrap();
        assert_eq!(parsed["result"]["image_attached"], true);
        assert!(parsed["result"].get("image_b64").is_none());
        assert_eq!(parsed["result"]["targets"][0]["shortId"], "n1");
    }

    #[test]
    fn origin_device_routing_prefers_sender_and_maps_open_url() {
        let local = ControlDeviceEntry {
            id: "host-b-node".into(),
            node_id: "host-b-node".into(),
            kind: "desktop",
            name: "Host-B".into(),
            host_platform: "linux".into(),
            is_local: true,
            online: true,
            h264_supported: true,
            relation: "self",
            requires_approval: false,
            transport: "local",
        };
        let peer_a = ControlDeviceEntry {
            id: "peer-a-node".into(),
            node_id: "peer-a-node".into(),
            kind: "desktop",
            name: "Laptop-A".into(),
            host_platform: "windows".into(),
            is_local: false,
            online: true,
            h264_supported: true,
            relation: "self",
            requires_approval: false,
            transport: "mesh",
        };
        let phone = ControlDeviceEntry {
            id: "phone-1".into(),
            node_id: "phone-1".into(),
            kind: "phone",
            name: "Pixel".into(),
            host_platform: "android".into(),
            is_local: false,
            online: true,
            h264_supported: true,
            relation: "self",
            requires_approval: false,
            transport: "ws_bridge",
        };
        let devices = vec![local, peer_a.clone(), phone.clone()];

        let origin = TurnOriginDevice {
            device_id: "peer-a-node".into(),
            device_name: Some("Laptop-A".into()),
            platform: Some("windows".into()),
        };
        let matched =
            DeviceControlToolProvider::match_origin_device(&devices, &origin, None).unwrap();
        assert_eq!(matched.id, "peer-a-node");

        // Desktop action matches desktop origin; phone-only kind skips desktop origin
        assert_eq!(
            DeviceControlToolProvider::match_origin_device(&devices, &origin, Some("desktop"))
                .map(|d| d.id),
            Some("peer-a-node".to_owned())
        );
        assert!(
            DeviceControlToolProvider::match_origin_device(&devices, &origin, Some("phone"))
                .is_none()
        );

        // open_url maps to desktop.open_url on desktop and url.open on phone
        let (rpc_desk, params_desk, _) =
            build_rpc_invocation(&peer_a, "open_url", &json!({"url": "https://example.com"}))
                .unwrap();
        assert_eq!(rpc_desk, "desktop.open_url");
        assert_eq!(params_desk["url"], "https://example.com");

        let (rpc_phone, params_phone, _) =
            build_rpc_invocation(&phone, "open_url", &json!({"url": "https://example.com"}))
                .unwrap();
        assert_eq!(rpc_phone, "url.open");
        assert_eq!(params_phone["url"], "https://example.com");

        let (rpc_app_desk, params_app_desk, _) =
            build_rpc_invocation(&peer_a, "open_app", &json!({"app": "微信"})).unwrap();
        assert_eq!(rpc_app_desk, "desktop.open_app");
        assert_eq!(params_app_desk["app"], "微信");

        let (rpc_app_phone, params_app_phone, _) =
            build_rpc_invocation(&phone, "open_app", &json!({"app": "微信"})).unwrap();
        assert_eq!(rpc_app_phone, "app.open");
        assert_eq!(params_app_phone["app"], "微信");

        // OriginDevicePromptHook injects session-scoped prompt cleanly
        let store = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        store
            .lock()
            .unwrap()
            .insert(("intelligence-hub".to_owned(), "main".to_owned()), origin);
        let hook = OriginDevicePromptHook::new(store);
        let hub = AgentConfig::default_hub();
        let prompt = hook
            .extra_system_prompt_for_session(&hub, SessionKind::Main, "main")
            .expect("origin prompt");
        assert!(prompt.contains("Laptop-A"));
        assert!(prompt.contains("peer-a-node"));
        assert!(prompt.contains("open_url"));
        assert!(hook
            .extra_system_prompt_for_session(&hub, SessionKind::Main, "other-session")
            .is_none());
    }

    #[tokio::test]
    async fn guide_classification_and_dry_run_mode_preview_without_mutating_device() {
        let hub = DeviceHub::in_memory().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let _guard = hub
            .register_connection_with_caps(
                "android-dry-run-test",
                "mobile",
                Some("android"),
                Some("DryRun Phone"),
                Some("127.0.0.1"),
                DeviceCapabilities {
                    hands: false,
                    control: true,
                    full_disk: false,
                    os: Some("android".into()),
                    workspace: None,
                    acp_agents: Vec::new(),
                    mesh_node_id: None,
                    interactive: true,
                    focused: false,
                    visible: true,
                },
                tx,
            )
            .expect("connect mock android device");

        let provider = DeviceControlToolProvider::new(hub, None);
        assert_eq!(
            provider.classify_safety(
                DEVICE_CONTROL_TOOL_NAME,
                &json!({"action": "guide", "kind": "point", "x": 100, "y": 200})
            ),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            provider.classify_safety(
                DEVICE_CONTROL_TOOL_NAME,
                &json!({"action": "live_dsl", "text": "scroll down"})
            ),
            ToolSafetyClass::ExclusiveSerial
        );

        let ctx = dummy_ctx();
        let set_mode_out = provider
            .execute(
                &ctx,
                DEVICE_CONTROL_TOOL_NAME,
                &json!({
                    "action": "desktop_control",
                    "device_id": "android-dry-run-test",
                    "mode": "set_mode",
                    "control_mode": "dry_run"
                }),
            )
            .await
            .expect("handled");
        assert!(set_mode_out.ok, "set_mode failed: {}", set_mode_out.content);

        let mut ov_rx = DeviceTakeoverArbiter::global().subscribe_overlays();
        let act_out = provider
            .execute(
                &ctx,
                DEVICE_CONTROL_TOOL_NAME,
                &json!({
                    "action": "action",
                    "device_id": "android-dry-run-test",
                    "operation": "tap",
                    "x": 320,
                    "y": 640
                }),
            )
            .await
            .expect("handled");
        assert!(act_out.ok, "dry_run action failed: {}", act_out.content);
        let parsed: Value = serde_json::from_str(&act_out.content).unwrap();
        assert_eq!(parsed["result"]["dry_run"], true);
        assert_eq!(parsed["result"]["previewed"], true);
        assert!(
            rx.try_recv().is_err(),
            "dry_run must not dispatch real device_command"
        );
        let ov = ov_rx.try_recv().expect("preview overlay broadcast");
        assert!(ov.dry_run);
        assert_eq!(ov.device_id, "android-dry-run-test");

        // Restore mode so global arbiter state remains clean
        DeviceTakeoverArbiter::global().set_control_mode("android-dry-run-test", ControlMode::Drive);
    }
}
