//! Canonical `APP.yaml` manifest specification for Astmora Workbench Apps.
//!
//! Astmora cleanly separates two product ecosystems while sharing only pure low-level
//! security/runtime primitives (Zero-Trust scanner, `tree_sha256`, Vault credentials, MCP):
//! - **Astmora Apps (`APP.yaml`, `_ai/apps/<id>/`, `astmora-apps`)**: Full human-facing
//!   software strictly standardized into two canonical kinds (`AppType`):
//!   1. **Native App (`native`)**: Zero-iframe ESM UI (`ui.ui_module: ui/entry.mjs`) mounted
//!      directly into the host workbench with optional `script_rpc` / `http_service` backend.
//!   2. **Service App (`service`)**: Independent full-stack Web service (`ui.url: ${runtime.proxy_url}/...`
//!      or external URL) embedded via host HTTP/WS proxy.
//!   Legacy `html_entry` (sandbox iframe HTML) is deprecated and forbidden for new/store apps.
//! - **Astmora Capabilities (`SKILL.md` / `PLUGIN.yaml`, `_ai/plugins/<id>/`, `astmora-plugins`)**:
//!   Headless agent skills, SOPs, role blueprints, security guard hooks, and channel connectors.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use astmora_plugin_spec::{
    DeclarativeMcpServerSpec, PluginActionSpec as AppActionSpec,
    PluginCommandContribution as AppCommandContribution,
    PluginCompatibility as AppCompatibility,
    PluginComposerActionContribution as AppComposerActionContribution,
    PluginContributes as AppContributes, PluginDependsOn as AppDependsOn,
    PluginPermissions as AppPermissions, PluginRuntimeLocation as AppRuntimeLocation,
    PluginRuntimeSpec as AppRuntimeSpec,
    PluginSlashCommandContribution as AppSlashCommandContribution,
    PluginStatusBarContribution as AppStatusBarContribution,
    PluginWorkbenchPanelContribution as AppWorkbenchPanelContribution,
    ALLOWED_PLUGIN_ACTION_TYPES as ALLOWED_APP_ACTION_TYPES,
    ALLOWED_PLUGIN_BRIDGE_SCOPES as ALLOWED_APP_BRIDGE_SCOPES,
};

pub const APP_MANIFEST_FILENAME: &str = "APP.yaml";
pub const APP_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Canonical binary classification for Astmora Workbench Apps.
///
/// Astmora standardizes all workbench apps into exactly two types:
/// - `Native` (`"native"`): Zero-iframe ESM UI (`ui.ui_module: ui/entry.mjs`).
/// - `Service` (`"service"`): Independent Web service (`ui.url` or `runtime.ui_path`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppType {
    Native,
    Service,
}

impl AppType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Service => "service",
        }
    }
}

fn default_app_schema_version() -> u32 {
    APP_MANIFEST_SCHEMA_VERSION
}

fn default_open_mode() -> String {
    "embed".to_owned()
}

fn default_true() -> bool {
    true
}

/// Primary UI entry point for a Workbench App.
///
/// Canonical `APP.yaml` supports exactly two app entry modes:
/// - **Native App (`native`)**: declare `ui_module: ui/entry.mjs` (zero-iframe ESM).
/// - **Service App (`service`)**: declare `url: ${runtime.proxy_url}/...` (or external `http(s)://` URL).
/// `html_entry` is retained solely for legacy deserialization compatibility and is rejected by strict validation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUiEntrySpec {
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_module: Option<String>,
    /// Deprecated legacy HTML sandbox entry; forbidden by strict `APP.yaml` v1 validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bridge_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// `"embed"` (workbench inline view) | `"external"` (system browser)
    #[serde(default = "default_open_mode")]
    pub open_mode: String,
    #[serde(default = "default_true")]
    pub show_in_sidebar: bool,
    #[serde(default = "default_true")]
    pub app_chrome: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
}

/// Optional dedicated CLI entrypoint declared by an App (`agent.cli`).
///
/// Even without `agent.cli`, any App with an RPC backend (`runtime.rpc_path` or `runtime.rpc_script`)
/// is automatically operable by humans and AI agents via `astmora app call <app-id> <method>`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppCliBridgeSpec {
    /// Short CLI alias or command name (defaults to app id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional relative script inside the app directory (e.g. `scripts/cli.py` or `scripts/cli.mjs`)
    /// invoked safely via `astmora app run <app-id> -- <args>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// Optional external CLI binary name (e.g. `moraops`) documented in `SKILL.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Short usage hint shown in `astmora app info` and App Center detail views.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// Optional AI-Native agent bridge declared by an App so agents operate it via Skill + CLI.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppAgentBridgeSpec {
    /// Relative path to agent usage guide inside the app directory (defaults to `"SKILL.md"` if present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
    /// Optional dedicated CLI script/command metadata (`Skill + CLI` mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<AppCliBridgeSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<DeclarativeMcpServerSpec>,
}

/// Canonical `APP.yaml` file schema.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppManifestSpec {
    #[serde(default = "default_app_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub category: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// Primary UI entry (`ui:` canonical in `APP.yaml`, also accepts `nav_entry:` alias).
    #[serde(default, alias = "nav_entry", skip_serializing_if = "Option::is_none")]
    pub ui: Option<AppUiEntrySpec>,
    #[serde(default, skip_serializing_if = "AppContributes::is_empty")]
    pub contributes: AppContributes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<AppRuntimeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AppAgentBridgeSpec>,
    /// Legacy flat fields accepted for smooth migration from `PLUGIN.yaml`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<DeclarativeMcpServerSpec>,
    #[serde(default)]
    pub permissions: AppPermissions,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_schema: Vec<Value>,
    #[serde(default)]
    pub depends_on: AppDependsOn,
    #[serde(default)]
    pub compatibility: AppCompatibility,
}

impl AppManifestSpec {
    /// Returns merged required tools from `agent.required_tools` and top-level `required_tools`.
    pub fn effective_required_tools(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(ref agent) = self.agent {
            for t in &agent.required_tools {
                let s = t.trim();
                if !s.is_empty() && !out.iter().any(|x| x == s) {
                    out.push(s.to_owned());
                }
            }
        }
        for t in &self.required_tools {
            let s = t.trim();
            if !s.is_empty() && !out.iter().any(|x| x == s) {
                out.push(s.to_owned());
            }
        }
        out
    }

    /// Returns merged declarative MCP servers from `agent.mcp_servers` and top-level `mcp_servers`.
    pub fn effective_mcp_servers(&self) -> Vec<DeclarativeMcpServerSpec> {
        let mut out = Vec::new();
        if let Some(ref agent) = self.agent {
            out.extend(agent.mcp_servers.iter().cloned());
        }
        out.extend(self.mcp_servers.iter().cloned());
        out
    }

    /// True if this app exposes a Skill + CLI bridge (either explicit `agent.cli` or RPC backend).
    pub fn has_cli_bridge(&self) -> bool {
        self.agent
            .as_ref()
            .and_then(|a| a.cli.as_ref())
            .is_some()
            || self.runtime.as_ref().is_some_and(|r| {
                r.rpc_path.as_deref().is_some_and(|p| !p.trim().is_empty())
                    || r.rpc_script.as_deref().is_some_and(|p| !p.trim().is_empty())
            })
    }

    /// Classifies this manifest into the canonical binary `AppType` (`Native` or `Service`).
    pub fn app_type(&self) -> Option<AppType> {
        let has_ui_module = self
            .ui
            .as_ref()
            .and_then(|u| u.ui_module.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
        if has_ui_module {
            return Some(AppType::Native);
        }
        let has_url = self
            .ui
            .as_ref()
            .is_some_and(|u| !u.url.trim().is_empty());
        let has_runtime_ui_path = self
            .runtime
            .as_ref()
            .and_then(|r| r.ui_path.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
        if has_url || has_runtime_ui_path {
            return Some(AppType::Service);
        }
        None
    }

    /// Validates that this manifest strictly conforms to the binary `Native` / `Service` app spec.
    pub fn validate_app_type(&self) -> Result<AppType, String> {
        let has_legacy_html_ui = self
            .ui
            .as_ref()
            .and_then(|u| u.html_entry.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
        if has_legacy_html_ui {
            return Err(
                "APP.yaml 仅支持「原生应用 (`ui.ui_module`)」与「服务应用 (`ui.url` / `runtime.ui_path`)」，禁止使用已废弃的 `ui.html_entry`".to_owned(),
            );
        }
        for panel in &self.contributes.workbench_panels {
            if panel
                .html_entry
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                return Err(format!(
                    "workbench_panels[{}] 禁止使用已废弃的 `html_entry`，请改用 `ui_module`（原生应用）或 `url`（服务应用）",
                    panel.id
                ));
            }
        }
        let has_ui_module = self
            .ui
            .as_ref()
            .and_then(|u| u.ui_module.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
        let has_url = self
            .ui
            .as_ref()
            .is_some_and(|u| !u.url.trim().is_empty());
        let has_runtime_ui_path = self
            .runtime
            .as_ref()
            .and_then(|r| r.ui_path.as_deref())
            .is_some_and(|s| !s.trim().is_empty());

        if has_ui_module && has_url {
            return Err(
                "APP.yaml 不能同时声明 `ui.ui_module`（原生应用）与 `ui.url`（服务应用），请二选一"
                    .to_owned(),
            );
        }
        if has_ui_module {
            return Ok(AppType::Native);
        }
        if has_url || has_runtime_ui_path {
            return Ok(AppType::Service);
        }
        Err(
            "APP.yaml 必须明确归类为「原生应用 (`ui.ui_module`)」或「服务应用 (`ui.url` / `runtime.ui_path`)」"
                .to_owned(),
        )
    }

    /// True if this app exposes an agent guide, CLI bridge, or legacy MCP tools.
    pub fn has_agent_bridge(&self, has_skill_file: bool) -> bool {
        has_skill_file
            || self.agent.is_some()
            || self.has_cli_bridge()
            || !self.effective_mcp_servers().is_empty()
            || self
                .runtime
                .as_ref()
                .and_then(|r| r.mcp_path.as_deref())
                .is_some_and(|p| !p.trim().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_manifest_roundtrip_and_agent_bridge() {
        let raw = serde_json::json!({
            "schema_version": 1,
            "id": "mijia-home",
            "name": "米家智能家居",
            "version": "1.0.0",
            "category": "life",
            "icon": "home",
            "description": "米家设备控制与自动化应用",
            "ui": {
                "ui_module": "ui/entry.mjs",
                "title": "米家家居",
                "icon": "home",
                "open_mode": "embed",
                "show_in_sidebar": true,
                "app_chrome": true,
                "accent_color": "#00b894",
                "bridge_scopes": ["rpc", "storage", "chat:compose"]
            },
            "runtime": {
                "kind": "http_service",
                "command": "python3",
                "args": ["scripts/server.py", "--port", "${PORT}"],
                "health_path": "/health",
                "rpc_path": "/rpc"
            },
            "agent": {
                "guide": "SKILL.md",
                "required_tools": ["read", "bash"],
                "cli": {
                    "name": "mijia-home",
                    "summary": "astmora app call mijia-home <method>"
                }
            }
        });
        let spec: AppManifestSpec = serde_json::from_value(raw).unwrap();
        assert_eq!(spec.id, "mijia-home");
        assert_eq!(
            spec.ui.as_ref().and_then(|u| u.ui_module.as_deref()),
            Some("ui/entry.mjs")
        );
        assert_eq!(spec.effective_required_tools(), vec!["read", "bash"]);
        assert!(spec.has_cli_bridge());
        assert!(spec.has_agent_bridge(true));
        assert_eq!(spec.validate_app_type(), Ok(AppType::Native));
    }

    #[test]
    fn validates_strict_binary_native_and_service_app_types() {
        let service: AppManifestSpec = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "astmora-pm",
            "name": "PM",
            "version": "1.0.0",
            "ui": { "url": "${runtime.proxy_url}/ui" },
            "runtime": { "kind": "http_service" }
        }))
        .unwrap();
        assert_eq!(service.validate_app_type(), Ok(AppType::Service));

        let legacy_html: AppManifestSpec = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "legacy",
            "name": "Legacy",
            "version": "1.0.0",
            "ui": { "html_entry": "ui/index.html" }
        }))
        .unwrap();
        assert!(legacy_html.validate_app_type().is_err());

        let ambiguous: AppManifestSpec = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "both",
            "name": "Both",
            "version": "1.0.0",
            "ui": { "ui_module": "ui/entry.mjs", "url": "${runtime.proxy_url}/" }
        }))
        .unwrap();
        assert!(ambiguous.validate_app_type().is_err());
    }
}
