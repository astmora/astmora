//! Canonical schema definitions for Astmora `PLUGIN.yaml` package kind, permissions, dependencies,
//! declarative MCP servers, managed runtimes, brain scopes, and workbench UI contribution points.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Canonical product-level classification for every Astmora ecosystem package (`PLUGIN.yaml`).
///
/// Underlying packaging, Zero-Trust scanning, P2P module sync, and managed runtimes stay unified,
/// while the UI presents clear mental models:
/// - `app`: Human-facing workbench mini-app (with optional backend, MCP tools, and `SKILL.md`).
/// - `skill`: Headless agent skill (`SKILL.md` + optional deterministic scripts).
/// - `extension`: Headless host extension (security guard hook, channel adapter, or standalone MCP/service connector).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    App,
    #[default]
    Skill,
    Extension,
}

impl PluginKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Skill => "skill",
            Self::Extension => "extension",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "app" | "workbench_app" | "mini_app" => Some(Self::App),
            "skill" => Some(Self::Skill),
            "extension" | "ext" | "guard" | "connector" | "channel" => Some(Self::Extension),
            _ => None,
        }
    }

    pub fn is_app(self) -> bool {
        matches!(self, Self::App)
    }

    pub fn is_capability(self) -> bool {
        !self.is_app()
    }
}

/// Canonical single-source derivation of [`PluginKind`] for backward compatibility with manifests
/// and marketplace entries that omit an explicit `kind` field.
#[derive(Clone, Copy, Debug, Default)]
pub struct PluginKindInferenceInput {
    pub explicit: Option<PluginKind>,
    pub has_ui_capability: bool,
    pub has_nav_entry: bool,
    pub has_native_ui: bool,
    pub has_bundled_ui: bool,
    pub has_runtime_ui_path: bool,
    pub has_guard_capability: bool,
    pub has_channel_capability: bool,
    pub has_remote_service: bool,
    pub has_skill_doc: bool,
    pub has_adapter: bool,
    pub declared_mcp_count: usize,
}

pub fn infer_plugin_kind(input: PluginKindInferenceInput) -> PluginKind {
    if let Some(explicit) = input.explicit {
        return explicit;
    }
    if input.has_ui_capability
        || input.has_nav_entry
        || input.has_native_ui
        || input.has_bundled_ui
        || input.has_runtime_ui_path
    {
        return PluginKind::App;
    }
    if input.has_guard_capability
        || input.has_channel_capability
        || input.has_remote_service
        || (!input.has_skill_doc && (input.has_adapter || input.declared_mcp_count > 0))
    {
        return PluginKind::Extension;
    }
    PluginKind::Skill
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginPermissions {
    #[serde(default)]
    pub network_domains: Vec<String>,
    #[serde(default)]
    pub filesystem_write: String,
    #[serde(default)]
    pub exec_scripts: Option<bool>,
    /// Allowed Astmora Vault credential kinds this plugin may resolve via host-authorized API
    /// (e.g. `["database"]`, `["api_key"]`). Empty means only plugin-owned credentials (`plugin:<id>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credential_kinds: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RuntimeBinDep {
    pub name: String,
    #[serde(default)]
    pub check: String,
    #[serde(default)]
    pub min_version: String,
    #[serde(default)]
    pub install_hint: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EnvKeyDep {
    pub name: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub purpose: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginDependsOn {
    #[serde(default)]
    pub runtime_bins: Vec<RuntimeBinDep>,
    #[serde(default)]
    pub env_keys: Vec<EnvKeyDep>,
    #[serde(default)]
    pub model_capabilities: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginCompatibility {
    #[serde(default)]
    pub min_core_version: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginEvalConfig {
    #[serde(default)]
    pub suite: String,
    #[serde(default)]
    pub min_pass_rate: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DeclarativeMcpServerSpec {
    pub name: String,
    #[serde(default)]
    pub transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub env_keys: Vec<String>,
}

/// Canonical allowlist of `window.astmora` HTML sandbox bridge permission scopes.
/// Shared as the single source of truth across `astmora-core` and upper host applications.
pub const ALLOWED_PLUGIN_BRIDGE_SCOPES: &[&str] = &[
    "storage",
    "agents:read",
    "queues:read",
    "queues:write",
    "board:read",
    "events:emit",
    "rpc",
    "chat:compose",
    "ui:statusbar",
    "workspace:read",
    "net:fetch",
    "credentials:read",
    "credentials:write",
    "mesh:read",
];

/// Canonical allowlist of declarative action types supported by workbench contribution points.
pub const ALLOWED_PLUGIN_ACTION_TYPES: &[&str] = &[
    "open_ui",
    "open_panel",
    "run_prompt",
    "emit_event",
    "rpc",
    "open_url",
];

fn default_true_flag() -> bool {
    true
}

/// Declarative action triggered by a command, slash command, status bar item, or composer button.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginActionSpec {
    /// `"open_ui"` | `"open_panel"` | `"run_prompt"` | `"emit_event"` | `"rpc"` | `"open_url"`
    #[serde(rename = "type", alias = "action_type", default)]
    pub action_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Command Palette (`Cmd/Ctrl+K`) contribution declared by a plugin.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginCommandContribution {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(default)]
    pub action: PluginActionSpec,
}

/// Chat composer `/command` contribution declared by a plugin.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginSlashCommandContribution {
    /// Slash command identifier without leading `/` (e.g. `"board"`, `"pm"`).
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arg_hint: Option<String>,
    #[serde(default)]
    pub action: PluginActionSpec,
}

/// Right-side workbench tab contribution declared by a plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginWorkbenchPanelContribution {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_module: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bridge_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_width: Option<u32>,
}

/// Bottom desktop status-bar contribution declared by a plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginStatusBarContribution {
    pub id: String,
    /// `"left"` | `"right"`
    #[serde(default = "default_status_bar_side")]
    pub side: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    /// `"default"` | `"brand"` | `"ok"` | `"warn"` | `"danger"`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

fn default_status_bar_side() -> String {
    "right".to_owned()
}

/// Quick toolbar action contributed to the chat composer bar.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginComposerActionContribution {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<PluginActionSpec>,
}

/// Unified declarative VS Code-style contribution points for any Astmora plugin.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginContributes {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<PluginCommandContribution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slash_commands: Vec<PluginSlashCommandContribution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workbench_panels: Vec<PluginWorkbenchPanelContribution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status_bar: Vec<PluginStatusBarContribution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub composer_actions: Vec<PluginComposerActionContribution>,
}

impl PluginContributes {
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
            && self.slash_commands.is_empty()
            && self.workbench_panels.is_empty()
            && self.status_bar.is_empty()
            && self.composer_actions.is_empty()
    }
}

/// Declares where a plugin's managed backend runtime executes when the user is in Attach/Server mode.
/// - `server_proxied` (default): backend stays on the connected Host Server and is transparently
///   proxied (`/api/plugins/{id}/app/*`, `/rpc`, `/data/*`) so attached clients need zero local
///   Python/Node dependencies and avoid multi-writer SQLite conflicts.
/// - `client_local`: backend executes on the user's local client daemon (e.g. for direct local LAN
///   / hardware access) and synchronizes state & files via `Astmora Sync Protocol v1`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntimeLocation {
    #[default]
    ServerProxied,
    ClientLocal,
}

impl PluginRuntimeLocation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ServerProxied => "server_proxied",
            Self::ClientLocal => "client_local",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "server" | "server_proxied" => Some(Self::ServerProxied),
            "client" | "client_local" | "local" => Some(Self::ClientLocal),
            _ => None,
        }
    }
}

/// Generic managed backend runtime specification declared in `PLUGIN.yaml`.
/// Supports managed HTTP/MCP services, stdio MCP servers, and on-demand script RPC backends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRuntimeSpec {
    /// `"http_service"` | `"stdio_mcp"` | `"script_rpc"`
    #[serde(default)]
    pub kind: String,
    /// Execution location in Attach/Server mode (`server_proxied` default vs `client_local`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_location: Option<PluginRuntimeLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc_script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_path: Option<String>,
    #[serde(default = "default_true_flag")]
    pub auto_start: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// Declares which brain plane(s) a plugin is allowed to mount into.
/// - `all` (default): available in both front-brain (`main`) and back-brain (`brain-ops`) windows.
/// - `front_brain`: only mounted in user-facing front-brain (`main`) windows.
/// - `back_brain`: only mounted in async back-brain (`brain-ops`) windows, keeping front-brain prompts
///   and KV cache completely clean.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginBrainScope {
    #[default]
    All,
    FrontBrain,
    BackBrain,
}

impl PluginBrainScope {
    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    pub fn matches_session(self, is_back_brain: bool) -> bool {
        match self {
            Self::All => true,
            Self::FrontBrain => !is_back_brain,
            Self::BackBrain => is_back_brain,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_contributes_and_runtime_roundtrip() {
        let rt: PluginRuntimeSpec = serde_json::from_value(serde_json::json!({
            "kind": "script_rpc",
            "rpc_script": "scripts/rpc.py",
            "timeout_secs": 15
        }))
        .unwrap();
        assert_eq!(rt.kind, "script_rpc");
        assert!(rt.auto_start);

        let empty = PluginContributes::default();
        assert!(empty.is_empty());
        assert!(PluginBrainScope::BackBrain.matches_session(true));
        assert!(!PluginBrainScope::BackBrain.matches_session(false));
    }

    #[test]
    fn plugin_kind_inference_and_roundtrip() {
        assert_eq!(PluginKind::parse("app"), Some(PluginKind::App));
        assert_eq!(PluginKind::parse("skill"), Some(PluginKind::Skill));
        assert_eq!(PluginKind::parse("extension"), Some(PluginKind::Extension));
        assert_eq!(
            serde_json::to_string(&PluginKind::App).unwrap(),
            "\"app\""
        );
        assert_eq!(
            serde_json::from_str::<PluginKind>("\"extension\"").unwrap(),
            PluginKind::Extension
        );

        // UI / nav / native / bundled / runtime ui_path -> App
        assert_eq!(
            infer_plugin_kind(PluginKindInferenceInput {
                has_ui_capability: true,
                has_skill_doc: true,
                declared_mcp_count: 1,
                ..Default::default()
            }),
            PluginKind::App
        );
        // Guard / Channel / External remote service -> Extension
        assert_eq!(
            infer_plugin_kind(PluginKindInferenceInput {
                has_guard_capability: true,
                has_skill_doc: true,
                ..Default::default()
            }),
            PluginKind::Extension
        );
        assert_eq!(
            infer_plugin_kind(PluginKindInferenceInput {
                has_channel_capability: true,
                ..Default::default()
            }),
            PluginKind::Extension
        );
        assert_eq!(
            infer_plugin_kind(PluginKindInferenceInput {
                has_remote_service: true,
                ..Default::default()
            }),
            PluginKind::Extension
        );
        // Headless SKILL.md -> Skill
        assert_eq!(
            infer_plugin_kind(PluginKindInferenceInput {
                has_skill_doc: true,
                ..Default::default()
            }),
            PluginKind::Skill
        );
        // Explicit override always wins
        assert_eq!(
            infer_plugin_kind(PluginKindInferenceInput {
                explicit: Some(PluginKind::Extension),
                has_ui_capability: true,
                ..Default::default()
            }),
            PluginKind::Extension
        );
    }
}
