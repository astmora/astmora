use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use crate::{
    llm::{AcpAgentInfo, AcpError, AcpEvent, AcpTurnOutcome, AcpTurnRequest},
    mesh::{parse_mesh_node_id, MeshManager},
    moralink::{parse_moralink_asset_id, MoraLinkBridge, MORALINK_CLI_MISSING_MSG},
    runtime::{
        RemoteAcpExecutor, RemoteDeviceContext, RemoteWorkspaceExecutor, ToolContext,
        ToolExecutionOutput,
    },
};

use super::DeviceHub;

const DEFAULT_REMOTE_TOOL_TIMEOUT: Duration = Duration::from_secs(315);
const DEFAULT_REMOTE_PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// Routes `astmora-core` built-in workspace tools (`read`, `glob`, `grep`, `write`, `edit`, `bash`)
/// transparently to either:
/// - a built-in Astmora Mesh (`mesh:<node_id>`) peer over E2E encrypted QUIC RPC,
/// - a MoraLink (`ml:<asset_id>`) external plugin device over `MoraLinkBridge` (`fs.*` + `sys.shell`), or
/// - a registered native CLI / desktop node over `DeviceHub` WebSocket RPC (`tool.exec`).
pub struct DeviceRemoteWorkspaceExecutor {
    hub: DeviceHub,
    moralink: Option<MoraLinkBridge>,
    mesh: Option<MeshManager>,
}

impl DeviceRemoteWorkspaceExecutor {
    pub fn new(hub: DeviceHub) -> Self {
        Self {
            hub,
            moralink: None,
            mesh: None,
        }
    }

    pub fn with_moralink(hub: DeviceHub, moralink: MoraLinkBridge) -> Self {
        Self {
            hub,
            moralink: Some(moralink),
            mesh: None,
        }
    }

    pub fn with_bridges(hub: DeviceHub, moralink: MoraLinkBridge, mesh: MeshManager) -> Self {
        Self {
            hub,
            moralink: Some(moralink),
            mesh: Some(mesh),
        }
    }
}

fn is_remote_absolute_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.starts_with('/') || trimmed.starts_with('\\') || trimmed.starts_with('~') {
        return true;
    }
    let bytes = trimmed.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn join_remote_base(base_dir: &str, rel: &str) -> String {
    let raw_base = base_dir.trim().replace('\\', "/");
    let clean_base = if raw_base == "/" {
        "/"
    } else {
        raw_base.trim_end_matches('/')
    };
    let clean_rel = rel.trim().replace('\\', "/");
    let clean_rel = clean_rel.trim_start_matches("./");
    if clean_rel.is_empty() || clean_rel == "." {
        if clean_base.len() == 2 && clean_base.as_bytes()[1] == b':' {
            format!("{clean_base}/")
        } else {
            clean_base.to_owned()
        }
    } else if clean_base.is_empty() {
        clean_rel.to_owned()
    } else if clean_base == "/" {
        format!("/{clean_rel}")
    } else {
        format!("{clean_base}/{clean_rel}")
    }
}

fn apply_agent_default_workspace(
    tool_name: &str,
    arguments: &Value,
    default_workspace: Option<&str>,
) -> Value {
    let Some(base_dir) = default_workspace.map(str::trim).filter(|s| !s.is_empty()) else {
        return arguments.clone();
    };
    let Some(mut obj) = arguments.as_object().cloned() else {
        return arguments.clone();
    };
    match tool_name {
        "bash" | "shell" | "system_terminal" | "apply_patch" => {
            let existing = obj
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if existing.is_empty() {
                obj.insert("cwd".to_owned(), json!(join_remote_base(base_dir, ".")));
            } else if !is_remote_absolute_path(existing) {
                obj.insert(
                    "cwd".to_owned(),
                    json!(join_remote_base(base_dir, existing)),
                );
            }
        }
        "read" | "write" | "edit" | "list" | "glob" | "search" | "grep" => {
            let existing = obj
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if existing.is_empty() {
                if matches!(tool_name, "list" | "glob" | "search" | "grep") {
                    obj.insert("path".to_owned(), json!(join_remote_base(base_dir, ".")));
                }
            } else if !is_remote_absolute_path(existing) {
                obj.insert(
                    "path".to_owned(),
                    json!(join_remote_base(base_dir, existing)),
                );
            }
        }
        _ => {}
    }
    Value::Object(obj)
}

#[async_trait]
impl RemoteWorkspaceExecutor for DeviceRemoteWorkspaceExecutor {
    async fn execute(
        &self,
        device_id: &str,
        ctx: &ToolContext,
        tool_name: &str,
        arguments: &Value,
    ) -> ToolExecutionOutput {
        let scoped_args =
            apply_agent_default_workspace(tool_name, arguments, ctx.agent.workspace.as_deref());
        let arguments = &scoped_args;
        if let Some(node_id) = parse_mesh_node_id(device_id) {
            let Some(ref mesh) = self.mesh else {
                return ToolExecutionOutput::err(
                    "Astmora Mesh 未初始化，无法路由内置组网远端手脚命令",
                );
            };
            return mesh
                .execute_workspace_tool(node_id, tool_name, arguments)
                .await;
        }
        if let Some(asset_id) = parse_moralink_asset_id(device_id) {
            let Some(ref ml) = self.moralink else {
                return ToolExecutionOutput::err("MoraLink 插件桥接未初始化，无法路由远程手脚命令");
            };
            if !ml.is_cli_available() {
                return ToolExecutionOutput::err(MORALINK_CLI_MISSING_MSG);
            }
            if !ml.is_enabled() {
                return ToolExecutionOutput::err(
                    "MoraLink 插件尚未开启，请在设备管理中开启 MoraLink 或配置 moralink 凭证",
                );
            }
            return ml
                .execute_workspace_tool(asset_id, tool_name, arguments)
                .await;
        }
        if !self.hub.device_has_hands(device_id) {
            return ToolExecutionOutput::err(format!(
                "peer device '{device_id}' is offline or does not expose local hands; switch agent device back to local or reconnect the peer"
            ));
        }

        let payload = json!({
            "name": tool_name,
            "arguments": arguments,
        });
        match self
            .hub
            .call_command(device_id, "tool.exec", payload, DEFAULT_REMOTE_TOOL_TIMEOUT)
            .await
        {
            Ok(result) => {
                if let Some(text) = result.get("text").and_then(Value::as_str) {
                    ToolExecutionOutput {
                        ok: true,
                        content: text.to_owned(),
                        images: Vec::new(),
                        tool_path: arguments
                            .get("path")
                            .and_then(Value::as_str)
                            .map(|p| format!("device:{device_id}:{p}")),
                        tool_paths: Vec::new(),
                        fork_done_summary: None,
                        compact_applied: None,
                        error_code: None,
                        spilled_path: None,
                    }
                } else {
                    ToolExecutionOutput::ok_json(result)
                }
            }
            Err(err) => ToolExecutionOutput::err(format!(
                "remote device '{device_id}' tool `{tool_name}` failed: {err}"
            )),
        }
    }

    fn device_context(&self, device_id: &str) -> Option<RemoteDeviceContext> {
        if let Some(node_id) = parse_mesh_node_id(device_id) {
            let mesh = self.mesh.as_ref()?;
            let node = mesh.cached_node(node_id);
            let workspace = mesh.cached_workspace(node_id);
            let mut available_acp_agents: Vec<String> = mesh
                .cached_acp_agents(node_id)
                .into_iter()
                .filter(|a| a.available)
                .map(|a| a.id)
                .collect();
            if available_acp_agents.is_empty() {
                if let Some(ref n) = node {
                    available_acp_agents = n.capabilities.acp_agents.clone();
                }
            }
            available_acp_agents.sort();
            available_acp_agents.dedup();
            let (name, os, online) = match node {
                Some(n) => (
                    if n.name.trim().is_empty() {
                        node_id.to_owned()
                    } else {
                        n.name
                    },
                    (!n.os.trim().is_empty()).then_some(n.os),
                    n.online,
                ),
                None => (node_id.to_owned(), None, false),
            };
            return Some(RemoteDeviceContext {
                device_id: device_id.to_owned(),
                name,
                os,
                workspace: workspace.clone(),
                default_cwd: workspace,
                full_disk: true,
                online,
                available_acp_agents,
            });
        }
        if let Some(asset_id) = parse_moralink_asset_id(device_id) {
            let ml = self.moralink.as_ref()?;
            let asset = ml.cached_asset(asset_id);
            let mut available_acp_agents: Vec<String> = asset
                .as_ref()
                .map(|a| a.acp_agents.as_slice())
                .unwrap_or(&[])
                .iter()
                .filter(|a| a.available)
                .map(|a| a.id.clone())
                .collect();
            if available_acp_agents.is_empty() {
                available_acp_agents = ml
                    .cached_acp_agents(asset_id)
                    .into_iter()
                    .filter(|a| a.available)
                    .map(|a| a.id)
                    .collect();
            }
            available_acp_agents.sort();
            available_acp_agents.dedup();
            let (name, os, online) = match asset {
                Some(a) => {
                    let os = a.normalized_os();
                    (
                        a.display_name(),
                        (!os.is_empty()).then(|| os.to_owned()),
                        a.online,
                    )
                }
                None => (asset_id.to_owned(), None, false),
            };
            return Some(RemoteDeviceContext {
                device_id: device_id.to_owned(),
                name,
                os,
                workspace: None,
                default_cwd: None,
                full_disk: true,
                online,
                available_acp_agents,
            });
        }
        self.hub.device_context_info(device_id)
    }
}

/// Routes `astmora-core` ACP turns to either:
/// - a built-in Astmora Mesh (`mesh:<node_id>`) peer's local `AcpRuntime` over encrypted QUIC WS RPC,
/// - a MoraLink (`ml:<asset_id>`) node's local `AcpRuntime` over `MoraLinkBridge` (`/ws/v1/assets/{id}/acp`), or
/// - a registered native CLI / desktop device's local `AcpRuntime` over the unified `/ws` Remote ACP channel.
pub struct DeviceRemoteAcpExecutor {
    hub: DeviceHub,
    moralink: Option<MoraLinkBridge>,
    mesh: Option<MeshManager>,
}

impl DeviceRemoteAcpExecutor {
    pub fn new(hub: DeviceHub) -> Self {
        Self {
            hub,
            moralink: None,
            mesh: None,
        }
    }

    pub fn with_moralink(hub: DeviceHub, moralink: MoraLinkBridge) -> Self {
        Self {
            hub,
            moralink: Some(moralink),
            mesh: None,
        }
    }

    pub fn with_bridges(hub: DeviceHub, moralink: MoraLinkBridge, mesh: MeshManager) -> Self {
        Self {
            hub,
            moralink: Some(moralink),
            mesh: Some(mesh),
        }
    }
}

#[async_trait]
impl RemoteAcpExecutor for DeviceRemoteAcpExecutor {
    fn list_agents(&self, device_id: &str) -> Vec<AcpAgentInfo> {
        if let Some(node_id) = parse_mesh_node_id(device_id) {
            return self
                .mesh
                .as_ref()
                .map(|m| m.cached_acp_agents(node_id))
                .unwrap_or_default();
        }
        if let Some(asset_id) = parse_moralink_asset_id(device_id) {
            return self
                .moralink
                .as_ref()
                .map(|ml| ml.cached_acp_agents(asset_id))
                .unwrap_or_default();
        }
        self.hub.device_acp_agents(device_id)
    }

    async fn probe_agent(&self, device_id: &str, acp_agent: &str) -> Option<AcpAgentInfo> {
        if let Some(node_id) = parse_mesh_node_id(device_id) {
            let mesh = self.mesh.as_ref()?;
            return mesh
                .probe_remote_acp_agent(node_id, acp_agent, true)
                .await
                .ok()
                .flatten();
        }
        if let Some(asset_id) = parse_moralink_asset_id(device_id) {
            let ml = self.moralink.as_ref()?;
            return ml
                .probe_acp_agent(asset_id, acp_agent, true)
                .await
                .ok()
                .flatten();
        }
        self.hub
            .probe_remote_acp(device_id, acp_agent, true, DEFAULT_REMOTE_PROBE_TIMEOUT)
            .await
    }

    async fn run_turn(
        &self,
        device_id: &str,
        request: AcpTurnRequest,
        events: Option<mpsc::UnboundedSender<AcpEvent>>,
        cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<AcpTurnOutcome, AcpError> {
        if let Some(node_id) = parse_mesh_node_id(device_id) {
            let Some(ref mesh) = self.mesh else {
                return Err(AcpError::Unavailable(
                    "Astmora Mesh 未初始化，无法路由内置组网远端 ACP".into(),
                ));
            };
            return mesh
                .run_remote_acp_turn(node_id, request, events, cancel)
                .await;
        }
        if let Some(asset_id) = parse_moralink_asset_id(device_id) {
            let Some(ref ml) = self.moralink else {
                return Err(AcpError::Unavailable(
                    "MoraLink 插件桥接未初始化，无法路由远程 ACP".into(),
                ));
            };
            return ml.run_acp_turn(asset_id, request, events, cancel).await;
        }
        self.hub
            .run_remote_acp_turn(device_id, request, events, cancel)
            .await
    }

    async fn close_window(&self, device_id: &str, agent_id: &str, window_id: &str) {
        if let Some(node_id) = parse_mesh_node_id(device_id) {
            if let Some(ref mesh) = self.mesh {
                mesh.close_remote_acp_window(node_id, agent_id, window_id)
                    .await;
            }
            return;
        }
        if let Some(asset_id) = parse_moralink_asset_id(device_id) {
            if let Some(ref ml) = self.moralink {
                let _ = ml.close_acp_window(asset_id, agent_id, window_id).await;
            }
            return;
        }
        self.hub
            .close_remote_acp_window(device_id, agent_id, window_id);
    }
}

impl DeviceHub {
    /// Attach both `DeviceRemoteWorkspaceExecutor` (Source 1: server-dispatched Hands) and
    /// `DeviceRemoteAcpExecutor` (Source 2: remote local-ACP compute) to an `astmora-core` Runtime.
    pub fn attach_to_runtime(&self, runtime: &crate::runtime::Runtime) {
        runtime.set_remote_workspace_executor(Some(Arc::new(DeviceRemoteWorkspaceExecutor::new(
            self.clone(),
        ))));
        runtime.set_remote_acp_executor(Some(Arc::new(DeviceRemoteAcpExecutor::new(self.clone()))));
    }

    /// Attach both remote executors with the MoraLink core external plugin bridge enabled so
    /// sessions bound to `ml:<asset_id>` transparently route workspace Hands (`read/glob/grep/write/edit/bash`)
    /// AND remote ACP turns through MoraLink.
    pub fn attach_to_runtime_with_moralink(
        &self,
        runtime: &crate::runtime::Runtime,
        moralink: MoraLinkBridge,
    ) {
        runtime.set_remote_workspace_executor(Some(Arc::new(
            DeviceRemoteWorkspaceExecutor::with_moralink(self.clone(), moralink.clone()),
        )));
        runtime.set_remote_acp_executor(Some(Arc::new(DeviceRemoteAcpExecutor::with_moralink(
            self.clone(),
            moralink,
        ))));
    }

    /// Attach both remote executors with built-in Astmora Mesh (`mesh:<node_id>`) AND MoraLink
    /// bridges enabled so sessions can natively execute Hands & Remote ACP over Mesh QUIC.
    pub fn attach_to_runtime_with_bridges(
        &self,
        runtime: &crate::runtime::Runtime,
        moralink: MoraLinkBridge,
        mesh: MeshManager,
    ) {
        runtime.set_remote_workspace_executor(Some(Arc::new(
            DeviceRemoteWorkspaceExecutor::with_bridges(
                self.clone(),
                moralink.clone(),
                mesh.clone(),
            ),
        )));
        runtime.set_remote_acp_executor(Some(Arc::new(DeviceRemoteAcpExecutor::with_bridges(
            self.clone(),
            moralink,
            mesh,
        ))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_default_workspace_preserves_absolute_and_scopes_relative() {
        let base = Some("D:/projects/demo");

        // bash without cwd gets bound workspace
        let bash_default = apply_agent_default_workspace("bash", &json!({"command": "dir"}), base);
        assert_eq!(bash_default["cwd"], "D:/projects/demo");

        // bash with relative cwd joins against bound workspace
        let bash_rel = apply_agent_default_workspace(
            "bash",
            &json!({"command": "dir", "cwd": "packages/web"}),
            base,
        );
        assert_eq!(bash_rel["cwd"], "D:/projects/demo/packages/web");

        // bash with absolute cwd is untouched (soft default)
        let bash_abs = apply_agent_default_workspace(
            "bash",
            &json!({"command": "dir", "cwd": "C:/Windows"}),
            base,
        );
        assert_eq!(bash_abs["cwd"], "C:/Windows");

        // list without path defaults to bound workspace; read with relative path resolves inside it
        let list_default = apply_agent_default_workspace("list", &json!({}), base);
        assert_eq!(list_default["path"], "D:/projects/demo");

        let read_rel =
            apply_agent_default_workspace("read", &json!({"path": "./src/main.rs"}), base);
        assert_eq!(read_rel["path"], "D:/projects/demo/src/main.rs");

        // read with absolute path is untouched
        let read_abs = apply_agent_default_workspace("read", &json!({"path": "C:/a.txt"}), base);
        assert_eq!(read_abs["path"], "C:/a.txt");

        // drive root base gets trailing slash for "."
        let drive_default = apply_agent_default_workspace("bash", &json!({}), Some("D:"));
        assert_eq!(drive_default["cwd"], "D:/");

        // unix root "/" preserved
        let unix_root =
            apply_agent_default_workspace("read", &json!({"path": "etc/hosts"}), Some("/"));
        assert_eq!(unix_root["path"], "/etc/hosts");

        // None workspace leaves arguments unchanged
        let passthrough = apply_agent_default_workspace("list", &json!({}), None);
        assert!(passthrough.get("path").is_none());

        // apply_patch defaults cwd cleanly too
        let patch_default =
            apply_agent_default_workspace("apply_patch", &json!({"patch": "..."}), base);
        assert_eq!(patch_default["cwd"], "D:/projects/demo");
        let patch_rel = apply_agent_default_workspace(
            "apply_patch",
            &json!({"patch": "...", "cwd": "sub"}),
            base,
        );
        assert_eq!(patch_rel["cwd"], "D:/projects/demo/sub");
    }
}
