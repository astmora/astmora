use std::sync::mpsc as std_mpsc;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc as tokio_mpsc;
use tokio::time::{sleep, Duration};
use tokio_tungstenite::{connect_async, tungstenite::Message};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    Guide,
    DryRun,
    Background,
    Drive,
}

impl ControlMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "guide" => Some(Self::Guide),
            "dry_run" | "dry-run" => Some(Self::DryRun),
            "background" | "bg" => Some(Self::Background),
            "drive" => Some(Self::Drive),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Guide => "guide",
            Self::DryRun => "dry_run",
            Self::Background => "background",
            Self::Drive => "drive",
        }
    }

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Guide => "引导",
            Self::DryRun => "演练",
            Self::Background => "隔离屏",
            Self::Drive => "主屏",
        }
    }

    #[allow(dead_code)]
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Guide => "引",
            Self::DryRun => "演",
            Self::Background => "隔",
            Self::Drive => "主",
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub struct ConfirmRequest {
    pub confirm_id: String,
    pub device_id: String,
    #[serde(default)]
    pub category: String,
    pub summary: String,
    pub command: String,
    pub timeout_secs: u64,
    pub expires_at_ms: i64,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct DeviceOption {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub host_platform: String,
    pub is_local: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct OverlayShape {
    pub id: String,
    #[serde(default)]
    pub display_id: i32,
    pub kind: String,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub x2: Option<f64>,
    #[serde(default)]
    pub y2: Option<f64>,
    #[serde(default)]
    pub radius: Option<f64>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
    #[serde(default)]
    pub normalized: bool,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub ttl_ms: Option<u64>,
    #[serde(default)]
    pub dry_run: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct AiGesture {
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub display_id: i32,
    pub kind: String,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub x2: Option<f64>,
    #[serde(default)]
    pub y2: Option<f64>,
    #[serde(default)]
    pub normalized: bool,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub label: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RobotProfile {
    #[serde(default = "default_persona")]
    pub persona: String,
    #[serde(default = "default_true_flag")]
    pub sfx_enabled: bool,
    #[serde(default = "default_voice_style")]
    pub voice_style: String,
    #[serde(default)]
    pub tts_voice: String,
}

fn default_persona() -> String {
    "boy".to_owned()
}
fn default_true_flag() -> bool {
    true
}
fn default_voice_style() -> String {
    "cute_robot".to_owned()
}

impl RobotProfile {
    pub fn is_girl(&self) -> bool {
        self.persona.trim().eq_ignore_ascii_case("girl")
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub struct VoiceCallInvite {
    pub call_id: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub opening_line: String,
    #[serde(default)]
    pub urgency: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub struct PetProactiveCue {
    pub id: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub opening_line: String,
    #[serde(default)]
    pub urgency: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum LiveInbound {
    Connected {
        device_id: String,
    },
    Disconnected,
    StateUpdated {
        mode: ControlMode,
        human_takeover: bool,
        pending_confirms: Option<Vec<ConfirmRequest>>,
    },
    OverlayDraw(OverlayShape),
    OverlaysSync(Vec<OverlayShape>),
    AiGesture(AiGesture),
    ConfirmRequested(ConfirmRequest),
    ConfirmResolved {
        confirm_id: String,
    },
    VoiceCall {
        event: String,
        call: VoiceCallInvite,
    },
    PetProactive(PetProactiveCue),
    Notice {
        title: String,
        detail: String,
        level: String,
        attention_level: String,
        category: String,
    },
    ExternalVoiceState {
        active: bool,
    },
    RobotProfileUpdated(RobotProfile),
    PlannerStep {
        text: String,
        ok: bool,
        elapsed_ms: Option<u64>,
    },
    CommandResult {
        ok: bool,
        text: String,
        total_ms: Option<u64>,
    },
    TargetSwitched {
        device_id: String,
    },
    DevicesLoaded(Vec<DeviceOption>),
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub enum LiveOutbound {
    SetMode(ControlMode),
    Command {
        text: String,
        display: Option<String>,
    },
    ConfirmResponse { confirm_id: String, allow: bool },
    TriggerProactive {
        trigger: String,
        context: Option<String>,
    },
    EmergencyStop,
    Takeover,
    ResumeAgent,
    SwitchDevice(String),
    RefreshDevices,
    SetRobotProfile {
        persona: Option<String>,
        sfx_enabled: Option<bool>,
    },
}

pub fn normalize_http_base(raw: &str) -> String {
    let t = raw.trim().trim_end_matches('/');
    if t.is_empty() {
        "http://127.0.0.1:8000".to_owned()
    } else if t.starts_with("http://") || t.starts_with("https://") {
        t.to_owned()
    } else {
        format!("http://{t}")
    }
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

pub fn build_ws_url(http_base: &str, device_id: &str) -> String {
    let base = normalize_http_base(http_base);
    let ws_base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        format!("ws://{base}")
    };
    let dev = if device_id.trim().is_empty() {
        "local"
    } else {
        device_id.trim()
    };
    format!(
        "{ws_base}/api/live-control/ws?device_id={}",
        percent_encode_query(dev)
    )
}

pub struct LiveClientHandle {
    out_tx: tokio_mpsc::UnboundedSender<LiveOutbound>,
    in_rx: std_mpsc::Receiver<LiveInbound>,
}

impl LiveClientHandle {
    pub fn send(&self, msg: LiveOutbound) {
        let _ = self.out_tx.send(msg);
    }

    pub fn drain_inbound(&self) -> Vec<LiveInbound> {
        let mut out = Vec::new();
        while let Ok(item) = self.in_rx.try_recv() {
            out.push(item);
        }
        out
    }
}

pub fn spawn_live_client(
    http_base: String,
    initial_device_id: String,
    self_device_name: Option<String>,
) -> LiveClientHandle {
    let (out_tx, out_rx) = tokio_mpsc::unbounded_channel::<LiveOutbound>();
    let (in_tx, in_rx) = std_mpsc::channel::<LiveInbound>();
    let base = normalize_http_base(&http_base);

    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("build tokio runtime for astmora-pet");
        rt.block_on(run_client_loop(
            base,
            initial_device_id,
            self_device_name,
            out_rx,
            in_tx,
        ));
    });

    LiveClientHandle { out_tx, in_rx }
}

fn format_device_option(
    id: String,
    raw_name: String,
    kind: String,
    host_platform: String,
    is_local: bool,
    self_device_name: Option<&str>,
) -> DeviceOption {
    let is_phone = kind.eq_ignore_ascii_case("phone")
        || kind.eq_ignore_ascii_case("android")
        || host_platform.eq_ignore_ascii_case("android")
        || host_platform.eq_ignore_ascii_case("harmonyos");
    let icon = if is_phone { "📱" } else { "💻" };
    let matches_self = self_device_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|s| raw_name.eq_ignore_ascii_case(s))
        || (self_device_name.is_none() && is_local);
    let label = if matches_self {
        format!("{icon} 本机 ({raw_name})")
    } else {
        format!("{icon} {raw_name}")
    };
    DeviceOption {
        id,
        name: label,
        kind: if is_phone {
            "phone".to_owned()
        } else {
            "desktop".to_owned()
        },
        host_platform,
        is_local: matches_self || is_local,
    }
}

async fn fetch_devices(
    http: &reqwest::Client,
    base: &str,
    self_device_name: Option<&str>,
) -> Vec<DeviceOption> {
    let mut out: Vec<DeviceOption> = Vec::new();
    let ctrl_url = format!("{base}/api/control/devices?refresh=true");
    if let Ok(resp) = http.get(&ctrl_url).send().await {
        if resp.status().is_success() {
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(items) = val.get("devices").and_then(Value::as_array) {
                    for d in items {
                        if d.get("online").and_then(Value::as_bool) != Some(true) {
                            continue;
                        }
                        let id = d
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("")
                            .to_owned();
                        if id.is_empty() || out.iter().any(|x| x.id == id) {
                            continue;
                        }
                        let raw_name = d
                            .get("name")
                            .or_else(|| d.get("alias"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&id)
                            .to_owned();
                        let kind = d
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("desktop")
                            .to_owned();
                        let host_platform = d
                            .get("host_platform")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let is_local = d.get("is_local").and_then(Value::as_bool).unwrap_or(false);
                        out.push(format_device_option(
                            id,
                            raw_name,
                            kind,
                            host_platform,
                            is_local,
                            self_device_name,
                        ));
                    }
                }
            }
        }
    }

    if out.is_empty() {
        let fallback_url = format!("{base}/api/devices");
        if let Ok(resp) = http.get(fallback_url).send().await {
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(items) = val.get("devices").and_then(Value::as_array) {
                    for d in items {
                        let online = d.get("online").and_then(Value::as_bool).unwrap_or(false);
                        let kind = d.get("kind").and_then(Value::as_str).unwrap_or("");
                        if !online || !matches!(kind, "desktop" | "android" | "mesh") {
                            continue;
                        }
                        let raw_name = d
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .or_else(|| d.get("id").and_then(Value::as_str))
                            .unwrap_or("")
                            .to_owned();
                        let id = d
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&raw_name)
                            .to_owned();
                        let os = d
                            .get("os")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        if !raw_name.is_empty() && !out.iter().any(|x| x.id == id) {
                            out.push(format_device_option(
                                id,
                                raw_name,
                                kind.to_owned(),
                                os,
                                false,
                                self_device_name,
                            ));
                        }
                    }
                }
            }
        }
    }

    if out.is_empty() {
        out.push(DeviceOption {
            id: "local".to_owned(),
            name: "💻 本机".to_owned(),
            kind: "desktop".to_owned(),
            host_platform: String::new(),
            is_local: true,
        });
    } else {
        out.sort_by_key(|d| (!d.is_local, d.kind == "phone", d.name.to_lowercase()));
    }
    out
}

fn parse_control_state(val: &Value) -> (ControlMode, bool) {
    let mode = val
        .get("control_mode")
        .and_then(Value::as_str)
        .and_then(ControlMode::parse)
        .unwrap_or(ControlMode::Drive);
    let takeover = val
        .get("human_takeover")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (mode, takeover)
}

async fn run_client_loop(
    base: String,
    initial_device_id: String,
    self_device_name: Option<String>,
    mut out_rx: tokio_mpsc::UnboundedReceiver<LiveOutbound>,
    in_tx: std_mpsc::Sender<LiveInbound>,
) {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let mut current_device = initial_device_id;

    let devs = fetch_devices(&http, &base, self_device_name.as_deref()).await;
    if current_device == "local" {
        if let Some(local_dev) = devs.iter().find(|d| d.is_local).or_else(|| {
            self_device_name.as_deref().and_then(|s| {
                devs.iter()
                    .find(|d| d.name.eq_ignore_ascii_case(s) || d.id == s)
            })
        }) {
            current_device = local_dev.id.clone();
        }
    } else if let Some(matched) = devs
        .iter()
        .find(|d| d.id == current_device || d.name.eq_ignore_ascii_case(&current_device))
    {
        current_device = matched.id.clone();
    }
    let _ = in_tx.send(LiveInbound::DevicesLoaded(devs));

    loop {
        let ws_url = build_ws_url(&base, &current_device);
        match connect_async(&ws_url).await {
            Ok((stream, _)) => {
                let _ = in_tx.send(LiveInbound::Connected {
                    device_id: current_device.clone(),
                });
                let (mut ws_tx, mut ws_rx) = stream.split();
                let mut switch_target: Option<String> = None;

                loop {
                    tokio::select! {
                        biased;
                        out_opt = out_rx.recv() => {
                            let Some(out_msg) = out_opt else {
                                return;
                            };
                            match out_msg {
                                LiveOutbound::SwitchDevice(next) => {
                                    if next != current_device {
                                        switch_target = Some(next);
                                        break;
                                    }
                                }
                                LiveOutbound::RefreshDevices => {
                                    let devs = fetch_devices(&http, &base, self_device_name.as_deref()).await;
                                    let _ = in_tx.send(LiveInbound::DevicesLoaded(devs));
                                }
                                LiveOutbound::SetMode(mode) => {
                                    let payload = json!({ "type": "set_mode", "mode": mode.as_str() });
                                    if ws_tx.send(Message::Text(payload.to_string().into())).await.is_err() {
                                        break;
                                    }
                                }
                                LiveOutbound::Command { text, display } => {
                                    let mut payload = json!({
                                        "type": "command",
                                        "text": text,
                                        "display_id": 0,
                                    });
                                    if let Some(disp) = display
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                    {
                                        if let Some(obj) = payload.as_object_mut() {
                                            obj.insert(
                                                "display".to_owned(),
                                                Value::String(disp.to_owned()),
                                            );
                                        }
                                    }
                                    if ws_tx.send(Message::Text(payload.to_string().into())).await.is_err() {
                                        break;
                                    }
                                }
                                LiveOutbound::ConfirmResponse { confirm_id, allow } => {
                                    let payload = json!({
                                        "type": "confirm_response",
                                        "confirm_id": confirm_id,
                                        "allow": allow,
                                    });
                                    if ws_tx.send(Message::Text(payload.to_string().into())).await.is_err() {
                                        break;
                                    }
                                }
                                LiveOutbound::TriggerProactive { trigger, context } => {
                                    let http_c = http.clone();
                                    let url = format!("{base}/api/live-control/proactive-trigger");
                                    let dev = current_device.clone();
                                    tokio::spawn(async move {
                                        let mut body = json!({
                                            "device_id": dev,
                                            "trigger": trigger,
                                            "include_screen": true,
                                            "speak_on_pet": true,
                                        });
                                        if let Some(ctx) = context
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                        {
                                            if let Some(obj) = body.as_object_mut() {
                                                obj.insert(
                                                    "context".to_owned(),
                                                    Value::String(ctx.to_owned()),
                                                );
                                            }
                                        }
                                        let _ = http_c
                                            .post(&url)
                                            .timeout(Duration::from_secs(12))
                                            .json(&body)
                                            .send()
                                            .await;
                                    });
                                }
                                LiveOutbound::EmergencyStop => {
                                    let payload = json!({
                                        "type": "emergency_stop",
                                        "reason": "Astmora 悬浮中枢急停",
                                    });
                                    let _ = ws_tx.send(Message::Text(payload.to_string().into())).await;
                                    let stop_url = format!("{base}/api/live-control/emergency-stop");
                                    let _ = http.post(stop_url).json(&json!({
                                        "device_id": current_device,
                                        "reason": "Astmora 悬浮中枢急停",
                                    })).send().await;
                                }
                                LiveOutbound::Takeover => {
                                    let payload = json!({ "type": "human_input" });
                                    if ws_tx.send(Message::Text(payload.to_string().into())).await.is_err() {
                                        break;
                                    }
                                }
                                LiveOutbound::ResumeAgent => {
                                    let payload = json!({ "type": "resume_agent" });
                                    if ws_tx.send(Message::Text(payload.to_string().into())).await.is_err() {
                                        break;
                                    }
                                }
                                LiveOutbound::SetRobotProfile { persona, sfx_enabled } => {
                                    let http_c = http.clone();
                                    let url = format!("{base}/api/robot/profile");
                                    tokio::spawn(async move {
                                        let mut body = serde_json::Map::new();
                                        if let Some(p) = persona {
                                            body.insert("persona".to_owned(), Value::String(p));
                                            body.insert("sync_voice".to_owned(), Value::Bool(true));
                                        }
                                        if let Some(sfx) = sfx_enabled {
                                            body.insert("sfx_enabled".to_owned(), Value::Bool(sfx));
                                        }
                                        let _ = http_c
                                            .post(&url)
                                            .timeout(Duration::from_secs(6))
                                            .json(&Value::Object(body))
                                            .send()
                                            .await;
                                    });
                                }
                            }
                        }
                        ws_opt = ws_rx.next() => {
                            match ws_opt {
                                Some(Ok(Message::Text(raw))) => {
                                    handle_server_json(&raw, &in_tx);
                                }
                                Some(Ok(Message::Ping(p))) => {
                                    let _ = ws_tx.send(Message::Pong(p)).await;
                                }
                                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                }

                let _ = in_tx.send(LiveInbound::Disconnected);
                if let Some(next_dev) = switch_target {
                    current_device = next_dev;
                    continue;
                }
            }
            Err(_) => {
                let _ = in_tx.send(LiveInbound::Disconnected);
            }
        }

        // Wait up to 1.5s before reconnect, still draining any immediate outbound switches/stops.
        let delay = sleep(Duration::from_millis(1500));
        tokio::pin!(delay);
        loop {
            tokio::select! {
                _ = &mut delay => break,
                out_opt = out_rx.recv() => {
                    let Some(out_msg) = out_opt else { return; };
                    match out_msg {
                        LiveOutbound::SwitchDevice(next) => {
                            current_device = next;
                            break;
                        }
                        LiveOutbound::RefreshDevices => {
                            let devs = fetch_devices(&http, &base, self_device_name.as_deref()).await;
                            let _ = in_tx.send(LiveInbound::DevicesLoaded(devs));
                        }
                        LiveOutbound::EmergencyStop => {
                            let stop_url = format!("{base}/api/live-control/emergency-stop");
                            let _ = http.post(stop_url).json(&json!({
                                "device_id": current_device,
                                "reason": "Astmora 悬浮中枢急停",
                            })).send().await;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

fn handle_server_json(raw: &str, in_tx: &std_mpsc::Sender<LiveInbound>) {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "init" => {
            if let Some(cs) = val.get("controlState") {
                let (mode, human_takeover) = parse_control_state(cs);
                let pending = val
                    .get("pendingConfirms")
                    .and_then(|v| serde_json::from_value::<Vec<ConfirmRequest>>(v.clone()).ok());
                let _ = in_tx.send(LiveInbound::StateUpdated {
                    mode,
                    human_takeover,
                    pending_confirms: pending,
                });
            }
            if let Some(ovs) = val
                .get("activeOverlays")
                .and_then(|v| serde_json::from_value::<Vec<OverlayShape>>(v.clone()).ok())
            {
                let _ = in_tx.send(LiveInbound::OverlaysSync(ovs));
            }
            if let Some(busy) = val.get("externalVoiceBusy").and_then(Value::as_bool) {
                let _ = in_tx.send(LiveInbound::ExternalVoiceState { active: busy });
            }
            if let Some(prof) = val
                .get("robotProfile")
                .and_then(|v| serde_json::from_value::<RobotProfile>(v.clone()).ok())
            {
                let _ = in_tx.send(LiveInbound::RobotProfileUpdated(prof));
            }
        }
        "external_voice_state" => {
            if let Some(active) = val.get("active").and_then(Value::as_bool) {
                let _ = in_tx.send(LiveInbound::ExternalVoiceState { active });
            }
        }
        "robot_profile" => {
            if let Some(prof) = val
                .get("profile")
                .and_then(|v| serde_json::from_value::<RobotProfile>(v.clone()).ok())
            {
                let _ = in_tx.send(LiveInbound::RobotProfileUpdated(prof));
            }
        }
        "overlay_draw" => {
            if let Some(ov) = val
                .get("overlay")
                .and_then(|v| serde_json::from_value::<OverlayShape>(v.clone()).ok())
            {
                let _ = in_tx.send(LiveInbound::OverlayDraw(ov));
            }
        }
        "ai_gesture" => {
            if let Some(g) = val
                .get("gesture")
                .and_then(|v| serde_json::from_value::<AiGesture>(v.clone()).ok())
            {
                let _ = in_tx.send(LiveInbound::AiGesture(g));
            }
        }
        "takeover_changed" => {
            if let Some(cs) = val.get("controlState") {
                let (mode, human_takeover) = parse_control_state(cs);
                let _ = in_tx.send(LiveInbound::StateUpdated {
                    mode,
                    human_takeover,
                    pending_confirms: None,
                });
            }
        }
        "confirm_request" => {
            if let Some(req) = val
                .get("confirm")
                .and_then(|v| serde_json::from_value::<ConfirmRequest>(v.clone()).ok())
            {
                let _ = in_tx.send(LiveInbound::ConfirmRequested(req));
            }
        }
        "confirm_resolved" => {
            if let Some(cid) = val
                .get("resolution")
                .and_then(|r| r.get("confirm_id"))
                .and_then(Value::as_str)
            {
                let _ = in_tx.send(LiveInbound::ConfirmResolved {
                    confirm_id: cid.to_owned(),
                });
            }
        }
        "pet_proactive" => {
            if let Some(cue) = val
                .get("cue")
                .and_then(|v| serde_json::from_value::<PetProactiveCue>(v.clone()).ok())
            {
                if !cue.id.trim().is_empty() {
                    let _ = in_tx.send(LiveInbound::PetProactive(cue));
                }
            }
        }
        "voice_call" => {
            let event = val
                .get("event")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if !event.is_empty() {
                if let Some(call) = val
                    .get("call")
                    .and_then(|v| serde_json::from_value::<VoiceCallInvite>(v.clone()).ok())
                {
                    let _ = in_tx.send(LiveInbound::VoiceCall { event, call });
                }
            }
        }
        "notice" => {
            if let Some(n) = val.get("notice") {
                let title = n
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if !title.is_empty() {
                    let detail = n
                        .get("detail")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    let level = n
                        .get("level")
                        .and_then(Value::as_str)
                        .unwrap_or("info")
                        .trim()
                        .to_owned();
                    let attention_level = n
                        .get("attention_level")
                        .and_then(Value::as_str)
                        .unwrap_or("L1")
                        .trim()
                        .to_owned();
                    let category = n
                        .get("category")
                        .and_then(Value::as_str)
                        .unwrap_or("agent")
                        .trim()
                        .to_owned();
                    let _ = in_tx.send(LiveInbound::Notice {
                        title,
                        detail,
                        level,
                        attention_level,
                        category,
                    });
                }
            }
        }
        "planner_event" => {
            if let Some(ev) = val.get("event") {
                let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
                if ev_type == "status" {
                    if let Some(msg) = ev.get("message").and_then(Value::as_str) {
                        let _ = in_tx.send(LiveInbound::PlannerStep {
                            text: msg.to_owned(),
                            ok: true,
                            elapsed_ms: None,
                        });
                    }
                } else if ev_type == "line_planned" {
                    if let Some(line) = ev.get("line").and_then(Value::as_str) {
                        let _ = in_tx.send(LiveInbound::PlannerStep {
                            text: format!("规划: {line}"),
                            ok: true,
                            elapsed_ms: None,
                        });
                    }
                } else if ev_type == "line_executed" {
                    if let Some(line) = ev.get("line").and_then(Value::as_str) {
                        let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(0) + 1;
                        let ok = ev.get("ok").and_then(Value::as_bool).unwrap_or(true);
                        let ms = ev.get("elapsed_ms").and_then(Value::as_u64);
                        let _ = in_tx.send(LiveInbound::PlannerStep {
                            text: format!("执行 #{idx}: {line}"),
                            ok,
                            elapsed_ms: ms,
                        });
                    }
                }
            }
        }
        "command_result" => {
            if val
                .get("result")
                .and_then(|r| r.get("target_switched"))
                .and_then(Value::as_bool)
                == Some(true)
            {
                if let Some(dev_id) = val
                    .get("result")
                    .and_then(|r| r.get("target_device_id"))
                    .or_else(|| val.get("device_id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let _ = in_tx.send(LiveInbound::TargetSwitched {
                        device_id: dev_id.to_owned(),
                    });
                }
            }
            let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let total_ms = val
                .get("result")
                .and_then(|r| r.get("clocks"))
                .and_then(|c| c.get("total_ms"))
                .and_then(Value::as_u64);
            let text = summarize_command_result(&val, ok);
            let _ = in_tx.send(LiveInbound::CommandResult { ok, text, total_ms });
        }
        _ => {}
    }
}

fn friendly_host_label(url: &str) -> String {
    let trimmed = url
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = trimmed.split('/').next().unwrap_or(trimmed);
    let clean = host.strip_prefix("www.").unwrap_or(host);
    match clean {
        "baidu.com" => "百度".to_owned(),
        "google.com" => "谷歌".to_owned(),
        "bing.com" => "必应".to_owned(),
        "bilibili.com" | "search.bilibili.com" => "B站".to_owned(),
        "github.com" => "GitHub".to_owned(),
        "zhihu.com" => "知乎".to_owned(),
        "taobao.com" | "s.taobao.com" => "淘宝".to_owned(),
        "jd.com" | "search.jd.com" => "京东".to_owned(),
        "xiaohongshu.com" => "小红书".to_owned(),
        "douyin.com" => "抖音".to_owned(),
        "weibo.com" | "s.weibo.com" => "微博".to_owned(),
        "youtube.com" => "YouTube".to_owned(),
        "chatgpt.com" => "ChatGPT".to_owned(),
        "chat.deepseek.com" => "DeepSeek".to_owned(),
        other if !other.is_empty() => other.to_owned(),
        _ => "网页".to_owned(),
    }
}

pub fn summarize_command_result(val: &Value, ok: bool) -> String {
    if !ok {
        return val
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("执行未成功")
            .to_owned();
    }

    let Some(res) = val.get("result") else {
        return "指令已执行".to_owned();
    };

    let target_prefix = if res.get("target_switched").and_then(Value::as_bool) == Some(true) {
        res.get("target_device_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("[→ {s}] "))
            .unwrap_or_default()
    } else {
        String::new()
    };

    for key in ["reply", "summary"] {
        if let Some(msg) = res
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("{target_prefix}{msg}");
        }
    }

    if let Some(steps) = res.get("steps").and_then(Value::as_array) {
        if steps.first().and_then(|s| s.get("dry_run")).and_then(Value::as_bool) == Some(true) {
            return format!("{target_prefix}演练预览已标注到屏幕");
        }
        // Check last planner step's `detail.done` / `done` / `say`
        for step in steps.iter().rev() {
            let candidate = step.get("detail").unwrap_or(step);
            if let Some(done_msg) = candidate
                .get("done")
                .or_else(|| candidate.get("say"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return format!("{target_prefix}{done_msg}");
            }
        }
        if let Some(first) = steps.first() {
            if first.get("overlay").is_some() {
                return format!("{target_prefix}已在屏幕画出标注");
            }
            let inner = first.get("result").unwrap_or(first);
            if let Some(url) = inner.get("url").and_then(Value::as_str) {
                return format!("{target_prefix}已在浏览器打开{}", friendly_host_label(url));
            }
            if let Some(resolved) = inner.get("resolved").and_then(Value::as_str) {
                return format!("{target_prefix}已启动「{resolved}」");
            }
        }
    }

    if let Some(lines) = res.get("executed_lines").and_then(Value::as_u64) {
        return format!("{target_prefix}已完成 {lines} 步流式指令");
    }

    format!("{target_prefix}指令已执行")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_websocket_url_from_http_and_https_bases() {
        assert_eq!(
            build_ws_url("http://127.0.0.1:8000/", "local"),
            "ws://127.0.0.1:8000/api/live-control/ws?device_id=local"
        );
        assert_eq!(
            build_ws_url("https://dev.astmora.local:8443", "workstation 1"),
            "wss://dev.astmora.local:8443/api/live-control/ws?device_id=workstation%201"
        );
    }

    #[test]
    fn parses_control_modes_and_labels() {
        assert_eq!(ControlMode::parse("guide"), Some(ControlMode::Guide));
        assert_eq!(ControlMode::parse("DRY-RUN"), Some(ControlMode::DryRun));
        assert_eq!(ControlMode::parse("background"), Some(ControlMode::Background));
        assert_eq!(ControlMode::parse("drive"), Some(ControlMode::Drive));
        assert_eq!(ControlMode::parse("unknown"), None);
        assert_eq!(ControlMode::Background.label(), "隔离屏");
    }

    #[test]
    fn summarizes_url_app_overlay_and_planner_done_cleanly() {
        let url_res = json!({
            "ok": true,
            "result": {
                "steps": [{ "ok": true, "result": { "opened": true, "url": "https://www.baidu.com/s?wd=qq" } }]
            }
        });
        assert_eq!(summarize_command_result(&url_res, true), "已在浏览器打开百度");

        let ov_res = json!({
            "ok": true,
            "result": {
                "steps": [{ "ok": true, "overlay": { "kind": "circle" } }]
            }
        });
        assert_eq!(summarize_command_result(&ov_res, true), "已在屏幕画出标注");

        let plan_res = json!({
            "ok": true,
            "result": {
                "executed_lines": 2,
                "steps": [{ "index": 1, "detail": { "done": "无需操作" } }]
            }
        });
        assert_eq!(summarize_command_result(&plan_res, true), "无需操作");
    }

    #[test]
    fn parses_inbound_pet_proactive_ws_frames() {
        let (tx, rx) = std_mpsc::channel();
        let raw = json!({
            "type": "pet_proactive",
            "cue": {
                "id": "pet-proactive-123",
                "agent_id": "intelligence-hub",
                "agent_name": "傻妞",
                "session_id": "main",
                "reason": "主动对话 (idle_checkin)",
                "opening_line": "下午好，看你在琢磨 Paseo 呢，要不要我帮你查查它底细？",
                "urgency": "normal"
            }
        })
        .to_string();
        handle_server_json(&raw, &tx);
        match rx.try_recv().expect("expected PetProactive event") {
            LiveInbound::PetProactive(cue) => {
                assert_eq!(cue.id, "pet-proactive-123");
                assert_eq!(
                    cue.opening_line,
                    "下午好，看你在琢磨 Paseo 呢，要不要我帮你查查它底细？"
                );
            }
            other => panic!("unexpected inbound event: {other:?}"),
        }
    }

    #[test]
    fn parses_inbound_voice_call_ws_frames() {
        let (tx, rx) = std_mpsc::channel();
        let raw = json!({
            "type": "voice_call",
            "event": "ringing",
            "call": {
                "call_id": "vcall-test123",
                "agent_id": "intelligence-hub",
                "agent_name": "Astmora 智能中枢",
                "reason": "主动对话",
                "opening_line": "刚那批测试跑完了，要我帮你看下结果吗？",
                "urgency": "normal"
            }
        })
        .to_string();
        handle_server_json(&raw, &tx);
        match rx.try_recv().expect("expected VoiceCall event") {
            LiveInbound::VoiceCall { event, call } => {
                assert_eq!(event, "ringing");
                assert_eq!(call.call_id, "vcall-test123");
                assert_eq!(call.opening_line, "刚那批测试跑完了，要我帮你看下结果吗？");
            }
            other => panic!("unexpected inbound event: {other:?}"),
        }
    }

    #[test]
    fn parses_inbound_ai_gesture_ws_frames() {
        let (tx, rx) = std_mpsc::channel();
        let raw = json!({
            "type": "ai_gesture",
            "gesture": {
                "device_id": "local",
                "display_id": 0,
                "kind": "tap",
                "x": 640.0,
                "y": 420.0,
                "normalized": false,
                "label": "AI 点击 搜索"
            }
        })
        .to_string();
        handle_server_json(&raw, &tx);
        match rx.try_recv().expect("expected AiGesture event") {
            LiveInbound::AiGesture(g) => {
                assert_eq!(g.kind, "tap");
                assert_eq!(g.x, Some(640.0));
                assert_eq!(g.y, Some(420.0));
                assert_eq!(g.label, "AI 点击 搜索");
            }
            other => panic!("unexpected inbound event: {other:?}"),
        }
    }
}
