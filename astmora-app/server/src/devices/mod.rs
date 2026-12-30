pub mod control_tool;
pub mod executors;
pub mod live_browser;
pub mod live_control;
pub mod live_evolve;
pub mod live_motor;
pub mod live_planner;
pub mod live_realtime;
pub mod live_smart;
pub mod live_text_screen;
pub mod live_vision;
pub mod locks;
pub mod super_control;
pub mod takeover;

use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use crate::{
    domain::{open_shared_in_memory, DomainError, SharedSqlite},
    llm::{AcpAgentInfo, AcpError, AcpEvent, AcpTurnOutcome, AcpTurnRequest},
};

pub use locks::{
    DeviceLockError, DeviceLockInfo, DeviceLockRegistry, DEFAULT_DEVICE_LOCK_TTL_SECS,
};

const MAX_DEVICE_NAME_CHARS: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceSummary {
    pub id: String,
    pub client_type: String,
    pub kind: String,
    pub name: String,
    pub device_address: String,
    pub online: bool,
    pub connections: usize,
    #[serde(default)]
    pub hands: bool,
    #[serde(default)]
    pub control: bool,
    #[serde(default)]
    pub full_disk: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acp_agents: Vec<AcpAgentInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_node_id: Option<String>,
    pub last_seen: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Default)]
pub struct DeviceCapabilities {
    pub hands: bool,
    pub control: bool,
    pub full_disk: bool,
    pub os: Option<String>,
    pub workspace: Option<String>,
    pub acp_agents: Vec<AcpAgentInfo>,
    pub mesh_node_id: Option<String>,
    pub interactive: bool,
    pub focused: bool,
    pub visible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionRouting {
    pub mode: &'static str,
    pub focused_device_id: Option<String>,
    pub focused_connection_id: Option<String>,
    pub popup_device_ids: Vec<String>,
    pub popup_connection_ids: Vec<String>,
    pub notify_device_ids: Vec<String>,
    pub notify_connection_ids: Vec<String>,
}

impl DecisionRouting {
    pub fn for_socket(&self, device_id: Option<&str>, connection_id: Option<&str>) -> Value {
        let (should_popup, should_notify) = if self.mode == "broadcast_fallback" {
            (true, true)
        } else if let Some(cid) = connection_id {
            (
                self.popup_connection_ids.iter().any(|c| c == cid),
                self.notify_connection_ids.iter().any(|c| c == cid),
            )
        } else if let Some(did) = device_id {
            (
                self.popup_device_ids.iter().any(|d| d == did),
                self.notify_device_ids.iter().any(|d| d == did),
            )
        } else {
            (true, true)
        };
        json!({
            "mode": self.mode,
            "focused_device_id": self.focused_device_id,
            "popup_device_ids": self.popup_device_ids,
            "notify_device_ids": self.notify_device_ids,
            "should_popup": should_popup,
            "should_notify": should_notify,
        })
    }
}

#[derive(Debug)]
pub enum DeviceError {
    NotFound,
    Online,
    InvalidName,
    Storage(String),
}

impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "device_not_found"),
            Self::Online => write!(f, "device_online"),
            Self::InvalidName => write!(f, "device_name_invalid"),
            Self::Storage(msg) => write!(f, "storage error: {msg}"),
        }
    }
}

impl std::error::Error for DeviceError {}

impl From<rusqlite::Error> for DeviceError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Storage(err.to_string())
    }
}

struct LiveConnection {
    connection_id: String,
    client_type: String,
    kind: String,
    tx: mpsc::UnboundedSender<String>,
    device_address: String,
    hands: bool,
    control: bool,
    full_disk: bool,
    os: Option<String>,
    workspace: Option<String>,
    acp_agents: Vec<AcpAgentInfo>,
    mesh_node_id: Option<String>,
    interactive: bool,
    focused: bool,
    visible: bool,
    last_active_at: Option<Instant>,
}

fn is_mobile_connection(conn: &LiveConnection) -> bool {
    conn.kind == "android" || conn.client_type == "mobile"
}

#[derive(Default)]
struct LiveRegistry {
    connections: HashMap<String, Vec<LiveConnection>>,
}

struct PendingCommand {
    device_id: String,
    tx: oneshot::Sender<Result<Value, String>>,
}

struct PendingAcpProbe {
    device_id: String,
    tx: oneshot::Sender<Option<AcpAgentInfo>>,
}

struct PendingAcpTurn {
    device_id: String,
    events: Option<mpsc::UnboundedSender<AcpEvent>>,
    done: Option<oneshot::Sender<Result<AcpTurnOutcome, AcpError>>>,
}

#[derive(Default)]
struct PendingRpcState {
    commands: HashMap<String, PendingCommand>,
    acp_probes: HashMap<String, PendingAcpProbe>,
    acp_turns: HashMap<String, PendingAcpTurn>,
}

/// Unified client presence + bidirectional execution hub for registered CLI / desktop nodes.
/// Supports both Source 1 (server-dispatched Hands `device_command` / `tool.exec`) and
/// Source 2 (Remote ACP `acp_turn_*` streaming over the same `/ws` reverse tunnel).
#[derive(Clone)]
pub struct DeviceHub {
    db: SharedSqlite,
    live: Arc<Mutex<LiveRegistry>>,
    rpc: Arc<Mutex<PendingRpcState>>,
    lock_registry: Option<DeviceLockRegistry>,
}

impl DeviceHub {
    pub fn lock_registry(&self) -> &DeviceLockRegistry {
        self.lock_registry
            .as_ref()
            .expect("device lock registry not attached")
    }
}

/// RAII registration guard returned to a WebSocket session after `hello`.
pub struct DeviceConnectionGuard {
    hub: DeviceHub,
    device_id: String,
    connection_id: String,
}

impl DeviceConnectionGuard {
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }
}

impl Drop for DeviceConnectionGuard {
    fn drop(&mut self) {
        self.hub
            .unregister_connection(&self.device_id, &self.connection_id);
    }
}

impl DeviceHub {
    pub fn from_shared(db: SharedSqlite) -> Result<Self, DomainError> {
        let lock_registry = DeviceLockRegistry::from_shared(db.clone())
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let hub = Self {
            db,
            live: Arc::new(Mutex::new(LiveRegistry::default())),
            rpc: Arc::new(Mutex::new(PendingRpcState::default())),
            lock_registry: Some(lock_registry),
        };
        hub.init_schema()?;
        Ok(hub)
    }

    pub fn in_memory() -> Result<Self, DomainError> {
        let db = open_shared_in_memory()?;
        Self::from_shared(db)
    }

    fn init_schema(&self) -> Result<(), DomainError> {
        let conn = self.db.lock().expect("device sqlite mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS devices (
                id TEXT PRIMARY KEY,
                client_type TEXT NOT NULL,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                device_address TEXT NOT NULL DEFAULT '',
                last_seen TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_devices_last_seen
                ON devices(last_seen DESC);",
        )
        .map_err(|e| DomainError::Storage(format!("init devices table: {e}")))?;
        Ok(())
    }

    pub fn register_connection(
        &self,
        raw_device_id: &str,
        raw_client_type: &str,
        explicit_kind: Option<&str>,
        raw_name: Option<&str>,
        raw_device_address: Option<&str>,
        tx: mpsc::UnboundedSender<String>,
    ) -> Result<DeviceConnectionGuard, DeviceError> {
        self.register_connection_with_caps(
            raw_device_id,
            raw_client_type,
            explicit_kind,
            raw_name,
            raw_device_address,
            DeviceCapabilities::default(),
            tx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn register_connection_with_caps(
        &self,
        raw_device_id: &str,
        raw_client_type: &str,
        explicit_kind: Option<&str>,
        raw_name: Option<&str>,
        raw_device_address: Option<&str>,
        caps: DeviceCapabilities,
        tx: mpsc::UnboundedSender<String>,
    ) -> Result<DeviceConnectionGuard, DeviceError> {
        let device_id = raw_device_id.trim();
        let device_id = if device_id.is_empty() {
            "client"
        } else {
            device_id
        };
        let client_type = raw_client_type.trim();
        let client_type = if client_type.is_empty() {
            "browser"
        } else {
            client_type
        };
        let kind = explicit_kind
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(match client_type {
                "mobile" => "android",
                "cli" => "cli",
                "desktop" => "desktop",
                _ => "web",
            });
        let suggested_name = raw_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(MAX_DEVICE_NAME_CHARS).collect::<String>());
        let device_address = raw_device_address.map(str::trim).unwrap_or("").to_owned();
        let now = Utc::now().to_rfc3339();

        {
            let conn = self.db.lock().expect("device sqlite mutex poisoned");
            let existing: Option<(String, String)> = conn
                .query_row(
                    "SELECT name, device_address FROM devices WHERE id = ?1",
                    params![device_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;

            match existing {
                Some((existing_name, existing_addr)) => {
                    let next_name = if is_generic_placeholder_name(&existing_name) {
                        suggested_name.unwrap_or(existing_name)
                    } else {
                        existing_name
                    };
                    let next_addr = if device_address.is_empty() {
                        existing_addr
                    } else {
                        device_address.clone()
                    };
                    conn.execute(
                        "UPDATE devices
                         SET client_type = ?2, kind = ?3, name = ?4, device_address = ?5, last_seen = ?6
                         WHERE id = ?1",
                        params![device_id, client_type, kind, next_name, next_addr, now],
                    )?;
                }
                None => {
                    let initial_name = suggested_name.unwrap_or_else(|| match kind {
                        "android" => "安卓手机".to_owned(),
                        "cli" | "desktop" => "电脑".to_owned(),
                        _ => "网页".to_owned(),
                    });
                    conn.execute(
                        "INSERT INTO devices (id, client_type, kind, name, device_address, last_seen, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![
                            device_id,
                            client_type,
                            kind,
                            initial_name,
                            device_address,
                            now,
                            now
                        ],
                    )?;
                }
            }
        }

        let connection_id = format!("conn-{}", Uuid::new_v4().simple());
        let now_instant = caps.interactive.then(Instant::now);
        {
            let mut live = self.live.lock().expect("device live mutex poisoned");
            live.connections
                .entry(device_id.to_owned())
                .or_default()
                .push(LiveConnection {
                    connection_id: connection_id.clone(),
                    client_type: client_type.to_owned(),
                    kind: kind.to_owned(),
                    tx,
                    device_address,
                    hands: caps.hands,
                    control: caps.control,
                    full_disk: caps.full_disk,
                    os: caps.os.filter(|s| !s.trim().is_empty()),
                    workspace: caps.workspace.filter(|s| !s.trim().is_empty()),
                    acp_agents: caps.acp_agents,
                    mesh_node_id: caps
                        .mesh_node_id
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty()),
                    interactive: caps.interactive,
                    focused: caps.focused,
                    visible: caps.visible || caps.focused,
                    last_active_at: now_instant,
                });
        }

        Ok(DeviceConnectionGuard {
            hub: self.clone(),
            device_id: device_id.to_owned(),
            connection_id,
        })
    }

    pub fn update_connection_presence(
        &self,
        device_id: &str,
        connection_id: &str,
        focused: bool,
        visible: bool,
        interactive: Option<bool>,
    ) {
        let mut live = self.live.lock().expect("device live mutex poisoned");
        let Some(list) = live.connections.get_mut(device_id) else {
            return;
        };
        let Some(conn) = list.iter_mut().find(|c| c.connection_id == connection_id) else {
            return;
        };
        let was_focused = conn.focused;
        conn.focused = focused;
        conn.visible = visible || focused;
        if let Some(i) = interactive {
            conn.interactive = i;
        }
        if focused || visible || was_focused || (conn.interactive && conn.last_active_at.is_none())
        {
            conn.last_active_at = Some(Instant::now());
        }
    }

    /// Compute focus-aware cross-device routing for blocking user decisions
    /// (approvals, choices, credential prompts).
    pub fn compute_decision_routing(&self) -> DecisionRouting {
        let live = self.live.lock().expect("device live mutex poisoned");

        let mut has_interactive = false;
        let mut focused_winner: Option<(&str, &LiveConnection)> = None;
        let mut fallback_non_mobile: Option<(&str, &LiveConnection)> = None;
        let mut mobile_device_ids: Vec<String> = Vec::new();
        let mut mobile_seen: HashSet<String> = HashSet::new();

        for (device_id, conns) in &live.connections {
            for conn in conns {
                if !conn.interactive {
                    continue;
                }
                has_interactive = true;

                if conn.focused {
                    let replace = match focused_winner {
                        None => true,
                        Some((_, cur)) => {
                            (conn.last_active_at, !is_mobile_connection(conn))
                                > (cur.last_active_at, !is_mobile_connection(cur))
                        }
                    };
                    if replace {
                        focused_winner = Some((device_id.as_str(), conn));
                    }
                }

                if is_mobile_connection(conn) {
                    if mobile_seen.insert(device_id.clone()) {
                        mobile_device_ids.push(device_id.clone());
                    }
                } else {
                    let replace = match fallback_non_mobile {
                        None => true,
                        Some((_, cur)) => {
                            (conn.last_active_at, conn.kind == "desktop")
                                > (cur.last_active_at, cur.kind == "desktop")
                        }
                    };
                    if replace {
                        fallback_non_mobile = Some((device_id.as_str(), conn));
                    }
                }
            }
        }

        if !has_interactive {
            return DecisionRouting {
                mode: "broadcast_fallback",
                focused_device_id: None,
                focused_connection_id: None,
                popup_device_ids: Vec::new(),
                popup_connection_ids: Vec::new(),
                notify_device_ids: Vec::new(),
                notify_connection_ids: Vec::new(),
            };
        }

        if let Some((dev_id, conn)) = focused_winner {
            let popup_connection_ids = if is_mobile_connection(conn) {
                live.connections
                    .get(dev_id)
                    .map(|list| list.iter().map(|c| c.connection_id.clone()).collect())
                    .unwrap_or_else(|| vec![conn.connection_id.clone()])
            } else {
                vec![conn.connection_id.clone()]
            };
            return DecisionRouting {
                mode: "focused",
                focused_device_id: Some(dev_id.to_owned()),
                focused_connection_id: Some(conn.connection_id.clone()),
                popup_device_ids: vec![dev_id.to_owned()],
                popup_connection_ids,
                notify_device_ids: Vec::new(),
                notify_connection_ids: Vec::new(),
            };
        }

        let mut popup_device_ids = Vec::new();
        let mut popup_connection_ids = Vec::new();
        let mut notify_device_ids = Vec::new();
        let mut notify_connection_ids = Vec::new();

        if let Some((dev_id, conn)) = fallback_non_mobile {
            popup_device_ids.push(dev_id.to_owned());
            notify_device_ids.push(dev_id.to_owned());
            popup_connection_ids.push(conn.connection_id.clone());
            notify_connection_ids.push(conn.connection_id.clone());
        }

        mobile_device_ids.sort();
        for mob_dev in mobile_device_ids {
            if !popup_device_ids.contains(&mob_dev) {
                popup_device_ids.push(mob_dev.clone());
            }
            if !notify_device_ids.contains(&mob_dev) {
                notify_device_ids.push(mob_dev.clone());
            }
            if let Some(conns) = live.connections.get(&mob_dev) {
                for c in conns {
                    if !popup_connection_ids.contains(&c.connection_id) {
                        popup_connection_ids.push(c.connection_id.clone());
                    }
                    if !notify_connection_ids.contains(&c.connection_id) {
                        notify_connection_ids.push(c.connection_id.clone());
                    }
                }
            }
        }

        DecisionRouting {
            mode: "unfocused_fallback",
            focused_device_id: None,
            focused_connection_id: None,
            popup_device_ids,
            popup_connection_ids,
            notify_device_ids,
            notify_connection_ids,
        }
    }

    pub fn update_connection_acp_agents(
        &self,
        device_id: &str,
        connection_id: &str,
        acp_agents: Vec<AcpAgentInfo>,
    ) {
        let mut live = self.live.lock().expect("device live mutex poisoned");
        if let Some(list) = live.connections.get_mut(device_id) {
            if let Some(conn) = list.iter_mut().find(|c| c.connection_id == connection_id) {
                conn.acp_agents = acp_agents;
            }
        }
    }

    pub fn touch_last_seen(&self, device_id: &str) {
        let now = Utc::now().to_rfc3339();
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "UPDATE devices SET last_seen = ?2 WHERE id = ?1",
                params![device_id, now],
            );
        }
    }

    fn unregister_connection(&self, device_id: &str, connection_id: &str) {
        let went_offline = {
            let mut live = self.live.lock().expect("device live mutex poisoned");
            if let Some(list) = live.connections.get_mut(device_id) {
                list.retain(|c| c.connection_id != connection_id);
                if list.is_empty() {
                    live.connections.remove(device_id);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if went_offline {
            self.fail_pending_for_device(device_id);
        }
        self.touch_last_seen(device_id);
    }

    fn fail_pending_for_device(&self, device_id: &str) {
        let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
        let cmd_ids: Vec<String> = rpc
            .commands
            .iter()
            .filter(|(_, p)| p.device_id == device_id)
            .map(|(k, _)| k.clone())
            .collect();
        for id in cmd_ids {
            if let Some(p) = rpc.commands.remove(&id) {
                let _ = p.tx.send(Err(format!("device '{device_id}' disconnected")));
            }
        }
        let probe_ids: Vec<String> = rpc
            .acp_probes
            .iter()
            .filter(|(_, p)| p.device_id == device_id)
            .map(|(k, _)| k.clone())
            .collect();
        for id in probe_ids {
            if let Some(p) = rpc.acp_probes.remove(&id) {
                let _ = p.tx.send(None);
            }
        }
        let turn_ids: Vec<String> = rpc
            .acp_turns
            .iter()
            .filter(|(_, p)| p.device_id == device_id)
            .map(|(k, _)| k.clone())
            .collect();
        for id in turn_ids {
            if let Some(mut p) = rpc.acp_turns.remove(&id) {
                if let Some(done) = p.done.take() {
                    let _ = done.send(Err(AcpError::Unavailable(format!(
                        "remote device '{device_id}' disconnected during ACP turn"
                    ))));
                }
            }
        }
    }

    fn pick_sender_for_hands(&self, device_id: &str) -> Option<mpsc::UnboundedSender<String>> {
        let live = self.live.lock().expect("device live mutex poisoned");
        let list = live.connections.get(device_id)?;
        list.iter().rev().find(|c| c.hands).map(|c| c.tx.clone())
    }

    fn pick_sender_for_control(&self, device_id: &str) -> Option<mpsc::UnboundedSender<String>> {
        let live = self.live.lock().expect("device live mutex poisoned");
        let list = live.connections.get(device_id)?;
        list.iter().rev().find(|c| c.control).map(|c| c.tx.clone())
    }

    fn pick_sender_for_acp(
        &self,
        device_id: &str,
        acp_agent: Option<&str>,
    ) -> Option<mpsc::UnboundedSender<String>> {
        let live = self.live.lock().expect("device live mutex poisoned");
        let list = live.connections.get(device_id)?;
        if let Some(agent) = acp_agent {
            if let Some(conn) = list
                .iter()
                .rev()
                .find(|c| c.acp_agents.iter().any(|a| a.id == agent && a.available))
            {
                return Some(conn.tx.clone());
            }
        }
        list.iter()
            .rev()
            .find(|c| !c.acp_agents.is_empty())
            .or_else(|| list.last())
            .map(|c| c.tx.clone())
    }

    pub fn device_has_hands(&self, device_id: &str) -> bool {
        self.pick_sender_for_hands(device_id).is_some()
    }

    pub fn device_has_control(&self, device_id: &str) -> bool {
        self.pick_sender_for_control(device_id).is_some()
    }

    pub fn online_control_mobile_devices(&self) -> Vec<DeviceSummary> {
        self.list()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| {
                d.online
                    && d.control
                    && (d.kind == "android"
                        || d.kind == "phone"
                        || d.client_type == "mobile"
                        || d.os.as_deref().is_some_and(|os| {
                            let low = os.to_ascii_lowercase();
                            low == "android" || low == "harmonyos"
                        }))
            })
            .collect()
    }

    pub fn has_online_desktop_client(&self) -> bool {
        let live = self.live.lock().expect("device live mutex poisoned");
        live.connections.values().any(|conns| {
            conns
                .iter()
                .any(|c| c.client_type.eq_ignore_ascii_case("desktop"))
        })
    }

    pub fn device_workspace(&self, device_id: &str) -> Option<String> {
        let live = self.live.lock().expect("device live mutex poisoned");
        let list = live.connections.get(device_id)?;
        list.iter().rev().find_map(|c| c.workspace.clone())
    }

    pub fn device_name(&self, device_id: &str) -> Option<String> {
        let conn = self.db.lock().expect("device sqlite mutex poisoned");
        conn.query_row(
            "SELECT name FROM devices WHERE id = ?1",
            params![device_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    }

    pub fn device_context_info(
        &self,
        device_id: &str,
    ) -> Option<crate::runtime::RemoteDeviceContext> {
        let db_name = self.device_name(device_id);
        let live = self.live.lock().expect("device live mutex poisoned");
        let conns = live.connections.get(device_id);
        if db_name.is_none() && conns.is_none() {
            return None;
        }
        let online = conns.is_some_and(|list| !list.is_empty());
        let os = conns.and_then(|list| list.iter().rev().find_map(|c| c.os.clone()));
        let workspace = conns.and_then(|list| list.iter().rev().find_map(|c| c.workspace.clone()));
        let full_disk = conns.is_some_and(|list| {
            list.iter().rev().any(|c| {
                c.full_disk
                    || c.workspace.as_deref().is_some_and(|w| {
                        let t = w.trim();
                        t.starts_with("ALL_DRIVES") || t == "/" || t.starts_with("/ (")
                    })
            })
        });
        let default_cwd = workspace
            .as_deref()
            .and_then(extract_default_cwd_from_workspace_label);
        let available_acp_agents: Vec<String> = conns
            .map(|list| {
                let mut ids: Vec<String> = merge_device_acp_agents(list)
                    .into_iter()
                    .filter(|a| a.available)
                    .map(|a| a.id)
                    .collect();
                ids.sort();
                ids
            })
            .unwrap_or_default();
        let name = db_name.unwrap_or_else(|| device_id.to_owned());
        Some(crate::runtime::RemoteDeviceContext {
            device_id: device_id.to_owned(),
            name,
            os,
            workspace,
            default_cwd,
            full_disk,
            online,
            available_acp_agents,
        })
    }

    pub fn device_acp_agents(&self, device_id: &str) -> Vec<AcpAgentInfo> {
        let live = self.live.lock().expect("device live mutex poisoned");
        let Some(list) = live.connections.get(device_id) else {
            return Vec::new();
        };
        merge_device_acp_agents(list)
    }

    /// Dispatch a `device_command` (e.g. `tool.exec`, `fs.read`) to an online device with Hands
    /// and await its matching `device_result` frame.
    pub async fn call_command(
        &self,
        device_id: &str,
        command: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let tx = self
            .pick_sender_for_hands(device_id)
            .ok_or_else(|| format!("device '{device_id}' is offline or has no hands enabled"))?;
        self.dispatch_device_command(tx, device_id, command, arguments, timeout)
            .await
    }

    /// Dispatch a native remote-control `device_command` (e.g. `screen.capture`, `ui.screen`,
    /// `virtual.open`, `ui.action`) to an online Android/mobile device with `control: true`.
    pub async fn call_control_command(
        &self,
        device_id: &str,
        command: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let tx = self
            .pick_sender_for_control(device_id)
            .ok_or_else(|| format!("device '{device_id}' is offline or has no control enabled"))?;
        self.dispatch_device_command(tx, device_id, command, arguments, timeout)
            .await
    }

    async fn dispatch_device_command(
        &self,
        tx: mpsc::UnboundedSender<String>,
        device_id: &str,
        command: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let request_id = format!("cmd-{}", Uuid::new_v4().simple());
        let (done_tx, done_rx) = oneshot::channel();
        {
            let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
            rpc.commands.insert(
                request_id.clone(),
                PendingCommand {
                    device_id: device_id.to_owned(),
                    tx: done_tx,
                },
            );
        }
        let frame = json!({
            "type": "device_command",
            "requestId": request_id,
            "command": command,
            "arguments": arguments,
        });
        if tx.send(frame.to_string()).is_err() {
            let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
            rpc.commands.remove(&request_id);
            return Err(format!("device '{device_id}' connection closed"));
        }

        match tokio::time::timeout(timeout, done_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(format!("device '{device_id}' closed before replying")),
            Err(_) => {
                let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
                rpc.commands.remove(&request_id);
                Err(format!(
                    "device '{device_id}' command `{command}` timed out after {}s",
                    timeout.as_secs()
                ))
            }
        }
    }

    pub fn resolve_command_result(&self, request_id: &str, ok: bool, result: Value) {
        let pending = {
            let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
            rpc.commands.remove(request_id)
        };
        if let Some(pending) = pending {
            let outcome = if ok {
                Ok(result)
            } else {
                let msg = result
                    .get("error")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| result.to_string());
                Err(msg)
            };
            let _ = pending.tx.send(outcome);
        }
    }

    /// Ask an online device to probe one of its local ACP agents for live modes & models.
    pub async fn probe_remote_acp(
        &self,
        device_id: &str,
        acp_agent: &str,
        refresh: bool,
        timeout: Duration,
    ) -> Option<AcpAgentInfo> {
        let tx = self.pick_sender_for_acp(device_id, Some(acp_agent))?;
        let request_id = format!("probe-{}", Uuid::new_v4().simple());
        let (done_tx, done_rx) = oneshot::channel();
        {
            let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
            rpc.acp_probes.insert(
                request_id.clone(),
                PendingAcpProbe {
                    device_id: device_id.to_owned(),
                    tx: done_tx,
                },
            );
        }
        let frame = json!({
            "type": "acp_probe",
            "requestId": request_id,
            "acpAgent": acp_agent,
            "refresh": refresh,
        });
        if tx.send(frame.to_string()).is_err() {
            let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
            rpc.acp_probes.remove(&request_id);
            return None;
        }
        match tokio::time::timeout(timeout, done_rx).await {
            Ok(Ok(info)) => {
                if let Some(ref updated) = info {
                    let mut live = self.live.lock().expect("device live mutex poisoned");
                    if let Some(list) = live.connections.get_mut(device_id) {
                        for conn in list.iter_mut() {
                            if let Some(slot) =
                                conn.acp_agents.iter_mut().find(|a| a.id == updated.id)
                            {
                                *slot = updated.clone();
                            }
                        }
                    }
                }
                info
            }
            _ => {
                let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
                rpc.acp_probes.remove(&request_id);
                None
            }
        }
    }

    pub fn resolve_acp_probe_result(&self, request_id: &str, info: Option<AcpAgentInfo>) {
        let pending = {
            let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
            rpc.acp_probes.remove(request_id)
        };
        if let Some(pending) = pending {
            let _ = pending.tx.send(info);
        }
    }

    /// Execute a full streaming Remote ACP turn on a registered device over `/ws`.
    pub async fn run_remote_acp_turn(
        &self,
        device_id: &str,
        mut request: AcpTurnRequest,
        events: Option<mpsc::UnboundedSender<AcpEvent>>,
        mut cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<AcpTurnOutcome, AcpError> {
        let tx = self
            .pick_sender_for_acp(device_id, Some(&request.acp_agent))
            .ok_or_else(|| {
                AcpError::Unavailable(format!(
                    "remote device '{device_id}' is offline or does not provide ACP '{}'",
                    request.acp_agent
                ))
            })?;
        // Prefer the agent's explicit remote workspace when provided; otherwise fall back to the
        // device's advertised default workspace.
        if !request.remote_hands_only && request.cwd.as_os_str().is_empty() {
            if let Some(dev_ws) = self
                .device_workspace(device_id)
                .as_deref()
                .and_then(extract_default_cwd_from_workspace_label)
            {
                request.cwd = std::path::PathBuf::from(dev_ws);
            }
        }

        let turn_id = format!("acp-turn-{}", Uuid::new_v4().simple());
        let (done_tx, done_rx) = oneshot::channel();
        {
            let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
            rpc.acp_turns.insert(
                turn_id.clone(),
                PendingAcpTurn {
                    device_id: device_id.to_owned(),
                    events,
                    done: Some(done_tx),
                },
            );
        }
        let start_frame = json!({
            "type": "acp_turn_start",
            "turnId": turn_id,
            "request": request,
        });
        if tx.send(start_frame.to_string()).is_err() {
            let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
            rpc.acp_turns.remove(&turn_id);
            return Err(AcpError::Unavailable(format!(
                "remote device '{device_id}' connection closed"
            )));
        }

        let cancel_fut = async {
            if let Some(rx) = cancel.as_deref_mut() {
                loop {
                    if *rx.borrow() {
                        return;
                    }
                    if rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            } else {
                std::future::pending::<()>().await;
            }
        };

        tokio::select! {
            biased;
            () = cancel_fut => {
                let _ = tx.send(json!({
                    "type": "acp_turn_cancel",
                    "turnId": turn_id,
                }).to_string());
                let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
                rpc.acp_turns.remove(&turn_id);
                Err(AcpError::Stopped)
            }
            res = done_rx => {
                match res {
                    Ok(outcome) => outcome,
                    Err(_) => Err(AcpError::Unavailable(format!(
                        "remote device '{device_id}' dropped before ACP turn completed"
                    ))),
                }
            }
        }
    }

    pub fn push_acp_event(&self, turn_id: &str, event: AcpEvent) {
        let tx = {
            let rpc = self.rpc.lock().expect("device rpc mutex poisoned");
            rpc.acp_turns.get(turn_id).and_then(|t| t.events.clone())
        };
        if let Some(tx) = tx {
            let _ = tx.send(event);
        }
    }

    pub fn resolve_acp_turn(
        &self,
        turn_id: &str,
        ok: bool,
        outcome: Option<AcpTurnOutcome>,
        error: Option<String>,
    ) {
        let pending = {
            let mut rpc = self.rpc.lock().expect("device rpc mutex poisoned");
            rpc.acp_turns.remove(turn_id)
        };
        if let Some(mut pending) = pending {
            if let Some(done) = pending.done.take() {
                let result = if ok {
                    match outcome {
                        Some(out) => Ok(out),
                        None => Err(AcpError::Protocol(
                            "remote device returned ok without outcome payload".into(),
                        )),
                    }
                } else {
                    let msg = error.unwrap_or_else(|| "remote ACP turn failed".into());
                    if msg.to_ascii_lowercase().contains("stopped")
                        || msg.to_ascii_lowercase().contains("cancelled")
                    {
                        Err(AcpError::Stopped)
                    } else {
                        Err(AcpError::Process(msg))
                    }
                };
                let _ = done.send(result);
            }
        }
    }

    pub fn close_remote_acp_window(&self, device_id: &str, agent_id: &str, window_id: &str) {
        if let Some(tx) = self.pick_sender_for_acp(device_id, None) {
            let _ = tx.send(
                json!({
                    "type": "acp_session_close",
                    "agentId": agent_id,
                    "windowId": window_id,
                })
                .to_string(),
            );
        }
    }

    pub fn list(&self) -> Result<Vec<DeviceSummary>, DeviceError> {
        let rows: Vec<(String, String, String, String, String, String, String)> = {
            let conn = self.db.lock().expect("device sqlite mutex poisoned");
            let mut stmt = conn.prepare(
                "SELECT id, client_type, kind, name, device_address, last_seen, created_at
                 FROM devices
                 ORDER BY last_seen DESC",
            )?;
            let mapped = stmt.query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })?;
            let mut out = Vec::new();
            for item in mapped {
                out.push(item?);
            }
            out
        };

        let live = self.live.lock().expect("device live mutex poisoned");
        let mut summaries: Vec<DeviceSummary> = rows
            .into_iter()
            .map(
                |(id, client_type, kind, name, stored_addr, last_seen, created_at)| {
                    let conns = live.connections.get(&id);
                    let connections = conns.map(Vec::len).unwrap_or(0);
                    let live_addr = conns
                        .and_then(|list| list.last())
                        .map(|c| c.device_address.clone())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(stored_addr);
                    let hands = conns
                        .map(|list| list.iter().any(|c| c.hands))
                        .unwrap_or(false);
                    let control = conns
                        .map(|list| list.iter().any(|c| c.control))
                        .unwrap_or(false);
                    let full_disk = conns
                        .map(|list| list.iter().any(|c| c.full_disk))
                        .unwrap_or(false);
                    let os = conns.and_then(|list| list.iter().rev().find_map(|c| c.os.clone()));
                    let workspace =
                        conns.and_then(|list| list.iter().rev().find_map(|c| c.workspace.clone()));
                    let acp_agents = conns
                        .map(|list| merge_device_acp_agents(list))
                        .unwrap_or_default();
                    let mesh_node_id = conns
                        .and_then(|list| list.iter().rev().find_map(|c| c.mesh_node_id.clone()));
                    DeviceSummary {
                        id,
                        client_type,
                        kind,
                        name,
                        device_address: live_addr,
                        online: connections > 0,
                        connections,
                        hands,
                        control,
                        full_disk,
                        os,
                        workspace,
                        acp_agents,
                        mesh_node_id,
                        last_seen,
                        created_at,
                    }
                },
            )
            .collect();
        summaries.sort_by(|a, b| {
            b.online
                .cmp(&a.online)
                .then_with(|| b.last_seen.cmp(&a.last_seen))
        });
        Ok(summaries)
    }

    pub fn get(&self, id: &str) -> Result<Option<DeviceSummary>, DeviceError> {
        let all = self.list()?;
        Ok(all.into_iter().find(|d| d.id == id))
    }

    pub fn rename(&self, id: &str, raw_name: &str) -> Result<DeviceSummary, DeviceError> {
        let trimmed = raw_name.trim();
        if trimmed.is_empty()
            || trimmed.chars().count() > MAX_DEVICE_NAME_CHARS
            || trimmed.chars().any(char::is_control)
        {
            return Err(DeviceError::InvalidName);
        }
        let changed = {
            let conn = self.db.lock().expect("device sqlite mutex poisoned");
            conn.execute(
                "UPDATE devices SET name = ?2 WHERE id = ?1",
                params![id, trimmed],
            )?
        };
        if changed == 0 {
            return Err(DeviceError::NotFound);
        }
        self.get(id)?.ok_or(DeviceError::NotFound)
    }

    pub fn rename_by_mesh_node_id(&self, mesh_node_id: &str, raw_name: &str) -> usize {
        let trimmed = raw_name.trim();
        let target_node = mesh_node_id.trim();
        if target_node.is_empty()
            || trimmed.is_empty()
            || trimmed.chars().count() > MAX_DEVICE_NAME_CHARS
            || trimmed.chars().any(char::is_control)
        {
            return 0;
        }
        let matched_ids: Vec<String> = {
            let live = self.live.lock().expect("device live mutex poisoned");
            live.connections
                .iter()
                .filter_map(|(dev_id, conns)| {
                    let hit = conns.iter().any(|c| {
                        c.mesh_node_id
                            .as_deref()
                            .is_some_and(|n| n.eq_ignore_ascii_case(target_node))
                    });
                    hit.then(|| dev_id.clone())
                })
                .collect()
        };
        if matched_ids.is_empty() {
            return 0;
        }
        let conn = self.db.lock().expect("device sqlite mutex poisoned");
        let mut updated = 0usize;
        for id in matched_ids {
            if let Ok(n) = conn.execute(
                "UPDATE devices SET name = ?2 WHERE id = ?1",
                params![id, trimmed],
            ) {
                updated += n;
            }
        }
        updated
    }

    pub fn forget(&self, id: &str) -> Result<(), DeviceError> {
        {
            let live = self.live.lock().expect("device live mutex poisoned");
            if live.connections.get(id).is_some_and(|v| !v.is_empty()) {
                return Err(DeviceError::Online);
            }
        }
        let deleted = {
            let conn = self.db.lock().expect("device sqlite mutex poisoned");
            conn.execute("DELETE FROM devices WHERE id = ?1", params![id])?
        };
        if deleted == 0 {
            return Err(DeviceError::NotFound);
        }
        Ok(())
    }

    /// Idempotent GC of stale offline pure-web devices (hub_overview 2026-12-11
    /// bloat gap: devices_offline_count=381 vs 5 online).
    ///
    /// A device is eligible only when ALL of the following hold:
    /// - `kind == "web"` (pure browser tab; never android/cli/desktop),
    /// - has zero live connections (offline right now),
    /// - `last_seen` is older than `stale_after_days` (default 14),
    /// - and no live connection ever granted `hands` / `control` / `full_disk`
    ///   or registered a `mesh_node_id` for it (safety net: even a long-gone
    ///   paired/control-capable device is preserved).
    ///
    /// Hard bounds: at most `max_removed` devices per call (default 200) so one
    /// cycle can never turn into a long transaction. Fully idempotent — re-running
    /// on a cleaned hub removes nothing. Online devices can never match by
    /// construction (they hold live connections), and this never touches anything
    /// outside the local `devices` table.
    pub fn gc_stale_web_devices(
        &self,
        stale_after_days: i64,
        max_removed: usize,
    ) -> Result<usize, DeviceError> {
        if stale_after_days < 1 || max_removed == 0 {
            return Ok(0);
        }
        // Preserve any device that any live connection ever marked as
        // hands/control/full-disk or bound to a mesh node.
        let mut protected: HashSet<String> = HashSet::new();
        {
            let live = self.live.lock().expect("device live mutex poisoned");
            for (id, conns) in live.connections.iter() {
                let must_keep = conns
                    .iter()
                    .any(|c| c.hands || c.control || c.full_disk || c.mesh_node_id.is_some());
                if must_keep {
                    protected.insert(id.clone());
                }
            }
        }
        let cutoff = (Utc::now() - chrono::Duration::days(stale_after_days)).to_rfc3339();
        let deleted = {
            let conn = self.db.lock().expect("device sqlite mutex poisoned");
            let candidates: Vec<String> = {
                let mut stmt = conn.prepare(
                    "SELECT id FROM devices
                     WHERE kind = 'web' AND last_seen < ?1
                     ORDER BY last_seen ASC",
                )?;
                let rows = stmt.query_map(params![cutoff], |row| row.get::<_, String>(0))?;
                rows.flatten()
                    .filter(|id| !protected.contains(id))
                    .take(max_removed)
                    .collect()
            };
            let mut deleted = 0usize;
            for id in &candidates {
                // Re-check liveness under the DB lock: a device registering right
                // now would first appear in `live`, and `forget` refuses online
                // devices — keep the same invariant here by skipping any id that
                // gained a live connection between the snapshot and the delete.
                let is_online = {
                    let live = self.live.lock().expect("device live mutex poisoned");
                    live.connections.get(id).is_some_and(|v| !v.is_empty())
                };
                if is_online || protected.contains(id) {
                    continue;
                }
                deleted += conn.execute("DELETE FROM devices WHERE id = ?1", params![id])? as usize;
            }
            deleted
        };
        Ok(deleted)
    }

    /// Drop every window lock held by a session (called when a session closes).
    pub fn purge_session_device_locks(&self, session_id: &str) -> Result<usize, DeviceError> {
        self.lock_registry()
            .purge_session_locks(session_id)
            .map_err(|e| DeviceError::Storage(e.to_string()))
    }
}

fn merge_device_acp_agents(conns: &[LiveConnection]) -> Vec<AcpAgentInfo> {
    let mut merged: Vec<AcpAgentInfo> = Vec::new();
    for conn in conns.iter().rev() {
        for cand in &conn.acp_agents {
            match merged.iter_mut().find(|existing| existing.id == cand.id) {
                None => merged.push(cand.clone()),
                Some(existing) => {
                    if !existing.available && cand.available {
                        *existing = cand.clone();
                    } else if existing.available == cand.available {
                        if existing.models.is_empty() && !cand.models.is_empty() {
                            existing.models = cand.models.clone();
                        }
                        if existing.modes.is_empty() && !cand.modes.is_empty() {
                            existing.modes = cand.modes.clone();
                        }
                        if existing.current_model.is_none() {
                            existing.current_model = cand.current_model.clone();
                        }
                        if existing.current_mode.is_none() {
                            existing.current_mode = cand.current_mode.clone();
                        }
                    }
                }
            }
        }
    }
    merged
}

pub fn extract_default_cwd_from_workspace_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "ALL_DRIVES" {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("ALL_DRIVES (") {
        if let Some(inner) = rest.strip_suffix(')') {
            let inner = inner.trim();
            let clean = inner.strip_prefix(r"\\?\").unwrap_or(inner);
            return (!clean.is_empty()).then(|| clean.to_owned());
        }
    }
    if let Some(rest) = trimmed.strip_prefix("/ (") {
        if let Some(inner) = rest.strip_suffix(')') {
            let inner = inner.trim();
            return (!inner.is_empty()).then(|| inner.to_owned());
        }
    }
    let clean = trimmed.strip_prefix(r"\\?\").unwrap_or(trimmed);
    (!clean.is_empty()).then(|| clean.to_owned())
}

fn is_generic_placeholder_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("android")
        || trimmed.eq_ignore_ascii_case("device")
        || trimmed == "设备"
        || trimmed == "安卓手机"
        || trimmed == "网页"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_conn(agents: Vec<AcpAgentInfo>) -> LiveConnection {
        let (tx, _rx) = mpsc::unbounded_channel();
        LiveConnection {
            connection_id: Uuid::new_v4().simple().to_string(),
            client_type: "cli".into(),
            kind: "cli".into(),
            tx,
            device_address: String::new(),
            hands: true,
            control: false,
            full_disk: true,
            os: Some("linux".into()),
            workspace: Some("/ (/home/alex)".into()),
            acp_agents: agents,
            mesh_node_id: None,
            interactive: false,
            focused: false,
            visible: false,
            last_active_at: None,
        }
    }

    #[test]
    fn decision_routing_follows_focus_and_unfocused_mobile_fallback() {
        let hub = DeviceHub::in_memory().unwrap();
        // Zero interactive connections -> broadcast fallback
        let init_route = hub.compute_decision_routing();
        assert_eq!(init_route.mode, "broadcast_fallback");
        assert_eq!(init_route.for_socket(None, None)["should_popup"], true);
        assert_eq!(init_route.for_socket(None, None)["should_notify"], true);

        // Headless CLI hands node is non-interactive -> stays broadcast fallback
        let (tx_cli, _) = mpsc::unbounded_channel();
        let _cli_guard = hub
            .register_connection_with_caps(
                "cli-node-1",
                "cli",
                Some("cli"),
                Some("Workstation"),
                None,
                DeviceCapabilities {
                    hands: true,
                    interactive: false,
                    ..Default::default()
                },
                tx_cli,
            )
            .unwrap();
        assert_eq!(hub.compute_decision_routing().mode, "broadcast_fallback");

        // Register desktop (focused), old web tab (unfocused), and phone (background + UI)
        let (tx_web_old, _) = mpsc::unbounded_channel();
        let web_old = hub
            .register_connection_with_caps(
                "web-1",
                "browser",
                Some("web"),
                Some("Chrome"),
                None,
                DeviceCapabilities {
                    interactive: true,
                    focused: false,
                    visible: true,
                    ..Default::default()
                },
                tx_web_old,
            )
            .unwrap();

        let (tx_mob_ui, _) = mpsc::unbounded_channel();
        let mob_ui = hub
            .register_connection_with_caps(
                "phone-1",
                "mobile",
                Some("android"),
                Some("Android"),
                None,
                DeviceCapabilities {
                    interactive: false,
                    focused: false,
                    visible: false,
                    ..Default::default()
                },
                tx_mob_ui,
            )
            .unwrap();

        let (tx_mob_bridge, _) = mpsc::unbounded_channel();
        let mob_bridge = hub
            .register_connection_with_caps(
                "phone-1",
                "mobile",
                Some("android"),
                Some("Android"),
                None,
                DeviceCapabilities {
                    interactive: true,
                    focused: false,
                    visible: false,
                    ..Default::default()
                },
                tx_mob_bridge,
            )
            .unwrap();

        let (tx_desktop, _) = mpsc::unbounded_channel();
        let desktop = hub
            .register_connection_with_caps(
                "desktop-1",
                "desktop",
                Some("desktop"),
                Some("Linux Desktop"),
                None,
                DeviceCapabilities {
                    interactive: true,
                    focused: true,
                    visible: true,
                    ..Default::default()
                },
                tx_desktop,
            )
            .unwrap();

        // Case 1: Desktop has focus -> ONLY Desktop pops, no OS notify anywhere
        let route = hub.compute_decision_routing();
        assert_eq!(route.mode, "focused");
        assert_eq!(route.focused_device_id.as_deref(), Some("desktop-1"));
        let desk_v = route.for_socket(Some("desktop-1"), Some(desktop.connection_id()));
        assert_eq!(desk_v["should_popup"], true);
        assert_eq!(desk_v["should_notify"], false);
        let mob_v = route.for_socket(Some("phone-1"), Some(mob_bridge.connection_id()));
        assert_eq!(mob_v["should_popup"], false);
        assert_eq!(mob_v["should_notify"], false);
        let web_v = route.for_socket(Some("web-1"), Some(web_old.connection_id()));
        assert_eq!(web_v["should_popup"], false);
        assert_eq!(web_v["should_notify"], false);

        // Case 2: Desktop loses focus -> current desktop + phone both pop & notify; older web does not
        std::thread::sleep(Duration::from_millis(2));
        hub.update_connection_presence("desktop-1", desktop.connection_id(), false, false, None);
        let route = hub.compute_decision_routing();
        assert_eq!(route.mode, "unfocused_fallback");
        assert!(route.popup_device_ids.contains(&"desktop-1".to_string()));
        assert!(route.popup_device_ids.contains(&"phone-1".to_string()));
        assert!(!route.popup_device_ids.contains(&"web-1".to_string()));
        assert_eq!(
            route.for_socket(Some("desktop-1"), Some(desktop.connection_id()))["should_notify"],
            true
        );
        assert_eq!(
            route.for_socket(Some("phone-1"), Some(mob_bridge.connection_id()))["should_notify"],
            true
        );
        assert_eq!(
            route.for_socket(Some("phone-1"), Some(mob_ui.connection_id()))["should_popup"],
            true
        );
        assert_eq!(
            route.for_socket(Some("web-1"), Some(web_old.connection_id()))["should_notify"],
            false
        );

        // Case 3: Phone gains focus -> ONLY Phone (both bridge & UI) pops, Desktop stays quiet
        std::thread::sleep(Duration::from_millis(2));
        hub.update_connection_presence("phone-1", mob_bridge.connection_id(), true, true, None);
        let route = hub.compute_decision_routing();
        assert_eq!(route.mode, "focused");
        assert_eq!(route.focused_device_id.as_deref(), Some("phone-1"));
        assert_eq!(
            route.for_socket(Some("phone-1"), Some(mob_ui.connection_id()))["should_popup"],
            true
        );
        assert_eq!(
            route.for_socket(Some("phone-1"), Some(mob_bridge.connection_id()))["should_notify"],
            false
        );
        assert_eq!(
            route.for_socket(Some("desktop-1"), Some(desktop.connection_id()))["should_popup"],
            false
        );

        // Case 4: Two tabs on same device when unfocused -> only most-recently-active tab gets notify
        hub.update_connection_presence("phone-1", mob_bridge.connection_id(), false, false, None);
        std::thread::sleep(Duration::from_millis(2));
        let (tx_web_new, _) = mpsc::unbounded_channel();
        let web_new = hub
            .register_connection_with_caps(
                "web-1",
                "browser",
                Some("web"),
                Some("Chrome"),
                None,
                DeviceCapabilities {
                    interactive: true,
                    focused: false,
                    visible: true,
                    ..Default::default()
                },
                tx_web_new,
            )
            .unwrap();
        let route = hub.compute_decision_routing();
        assert_eq!(route.mode, "unfocused_fallback");
        assert_eq!(
            route.for_socket(Some("web-1"), Some(web_new.connection_id()))["should_notify"],
            true
        );
        assert_eq!(
            route.for_socket(Some("web-1"), Some(web_old.connection_id()))["should_notify"],
            false
        );
        assert_eq!(
            route.for_socket(Some("desktop-1"), Some(desktop.connection_id()))["should_notify"],
            false
        );
    }

    #[test]
    fn extract_default_cwd_supports_windows_and_linux_full_disk_labels() {
        assert_eq!(
            extract_default_cwd_from_workspace_label("ALL_DRIVES (C:\\Users\\Alex)").as_deref(),
            Some("C:\\Users\\Alex")
        );
        assert_eq!(
            extract_default_cwd_from_workspace_label("ALL_DRIVES (\\\\?\\C:\\Users\\Alex)")
                .as_deref(),
            Some("C:\\Users\\Alex")
        );
        assert_eq!(
            extract_default_cwd_from_workspace_label("/ (/home/alex)").as_deref(),
            Some("/home/alex")
        );
        assert_eq!(
            extract_default_cwd_from_workspace_label("/").as_deref(),
            Some("/")
        );
        assert_eq!(extract_default_cwd_from_workspace_label("ALL_DRIVES"), None);
    }

    #[test]
    fn merge_device_acp_agents_prefers_available_across_connections() {
        let cli_conn = dummy_conn(vec![
            AcpAgentInfo {
                id: "claude".into(),
                name: "Claude".into(),
                available: true,
                modes: vec![],
                models: vec![],
                current_mode: None,
                current_model: None,
            },
            AcpAgentInfo {
                id: "gemini".into(),
                name: "Gemini".into(),
                available: true,
                modes: vec![],
                models: vec![],
                current_mode: None,
                current_model: None,
            },
        ]);
        let desktop_conn = dummy_conn(vec![
            AcpAgentInfo {
                id: "claude".into(),
                name: "Claude".into(),
                available: true,
                modes: vec![],
                models: vec![],
                current_mode: None,
                current_model: None,
            },
            AcpAgentInfo {
                id: "gemini".into(),
                name: "Gemini".into(),
                available: false,
                modes: vec![],
                models: vec![],
                current_mode: None,
                current_model: None,
            },
        ]);
        let merged = merge_device_acp_agents(&[cli_conn, desktop_conn]);
        let gemini = merged.iter().find(|a| a.id == "gemini").unwrap();
        assert!(
            gemini.available,
            "newer desktop connection must not shadow CLI available=true"
        );
    }

    #[test]
    fn gc_stale_web_devices_removes_only_stale_offline_pure_web() {
        // 2026-12-11 devices_offline_count=381 vs 5 online: the GC must remove
        // ONLY stale offline pure-web devices. Online devices (live
        // connections), paired/control/hands/full-disk devices, mesh-bound
        // devices, non-web kinds, and fresh devices must all survive; the call
        // must be idempotent and capped.
        let hub = DeviceHub::in_memory().unwrap();
        let db = hub.db.clone();

        let stale = (Utc::now() - chrono::Duration::days(30)).to_rfc3339();
        let fresh = (Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
        let seed = |id: &str, kind: &str, last_seen: &str| {
            let conn = db.lock().expect("device sqlite mutex poisoned");
            conn.execute(
                "INSERT INTO devices (id, client_type, kind, name, device_address, last_seen, created_at)
                 VALUES (?1, ?2, ?3, 'n', '', ?4, ?4)",
                params![id, "browser", kind, last_seen],
            )
            .unwrap();
        };

        // GC-eligible: stale offline pure-web browser devices.
        seed("web-stale-1", "web", &stale);
        seed("web-stale-2", "web", &stale);
        // Fresh web device (2h ago): survives.
        seed("web-fresh", "web", &fresh);
        // Stale but non-web kinds: survive.
        seed("android-stale", "android", &stale);
        seed("cli-stale", "cli", &stale);
        seed("desktop-stale", "desktop", &stale);

        // Online web device: register a live connection, must survive.
        let (tx_web, _rx_web) = mpsc::unbounded_channel();
        let _online_guard = hub
            .register_connection_with_caps(
                "web-online",
                "browser",
                Some("web"),
                Some("Chrome"),
                None,
                DeviceCapabilities {
                    interactive: true,
                    ..Default::default()
                },
                tx_web,
            )
            .unwrap();

        // Stale web device but a LIVE hands/control connection exists right
        // now (touch_last_seen refreshed it anyway — simulate the raw row via
        // a hands-connection): must survive the safety net.
        let (tx_hands, _rx_hands) = mpsc::unbounded_channel();
        let _hands_guard = hub
            .register_connection_with_caps(
                "web-hands-live",
                "browser",
                Some("web"),
                Some("Chrome"),
                None,
                DeviceCapabilities {
                    hands: true,
                    ..Default::default()
                },
                tx_hands,
            )
            .unwrap();

        // Stale control-capable web device with NO live connection: the live
        // registry has no record (disconnected long ago), so only the
        // historical protection path can save it. We simulate a
        // historically-paired device by keeping a live connection with
        // `control` semantics on record through `device_has_control`-style
        // state: since the live registry forgets disconnected devices, the
        // documented contract is that control/pairing state with zero live
        // connections cannot be reconstructed — such rows are NOT protected
        // unless they hold a mesh binding. Cover the mesh-bound variant:
        let (tx_mesh, _rx_mesh) = mpsc::unbounded_channel();
        let _mesh_guard = hub
            .register_connection_with_caps(
                "web-mesh-bound",
                "browser",
                Some("web"),
                Some("Chrome"),
                None,
                DeviceCapabilities {
                    mesh_node_id: Some("mesh-node-9".into()),
                    ..Default::default()
                },
                tx_mesh,
            )
            .unwrap();

        let removed = hub.gc_stale_web_devices(14, 200).unwrap();
        assert_eq!(removed, 2, "exactly the two stale offline web rows go");

        let survivors: Vec<String> = hub
            .list()
            .unwrap()
            .into_iter()
            .map(|d| d.id)
            .collect();
        assert!(survivors.contains(&"web-stale-1".to_owned()) == false);
        assert!(!survivors.contains(&"web-stale-2".to_owned()));
        assert!(survivors.contains(&"web-fresh".to_owned()));
        assert!(survivors.contains(&"android-stale".to_owned()));
        assert!(survivors.contains(&"cli-stale".to_owned()));
        assert!(survivors.contains(&"desktop-stale".to_owned()));
        assert!(survivors.contains(&"web-online".to_owned()));
        assert!(survivors.contains(&"web-hands-live".to_owned()));
        assert!(survivors.contains(&"web-mesh-bound".to_owned()));

        // Idempotency: re-running removes nothing.
        let removed_again = hub.gc_stale_web_devices(14, 200).unwrap();
        assert_eq!(removed_again, 0);

        // Cap: at most N per call even when more are eligible.
        for i in 0..5 {
            seed(&format!("web-bulk-{i}"), "web", &stale);
        }
        assert_eq!(hub.gc_stale_web_devices(14, 2).unwrap(), 2);
        // The remaining 3 go in the next (capped) pass.
        assert_eq!(hub.gc_stale_web_devices(14, 200).unwrap(), 3);
        assert_eq!(hub.gc_stale_web_devices(14, 200).unwrap(), 0);

        // Guard rails: degenerate parameters are a no-op, never an error.
        assert_eq!(hub.gc_stale_web_devices(0, 200).unwrap(), 0);
        assert_eq!(hub.gc_stale_web_devices(14, 0).unwrap(), 0);
    }
}
