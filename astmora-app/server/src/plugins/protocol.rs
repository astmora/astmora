use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PLUGIN_PROTOCOL_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCapability {
    Tools,
    Prompt,
    Guard,
    Channel,
    Ui,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginFieldType {
    Url,
    Secret,
    Text,
    Boolean,
    Select,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginFieldOption {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginConfigField {
    pub key: String,
    pub label: String,
    pub field_type: PluginFieldType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PluginFieldOption>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginTone {
    Online,
    Warning,
    Detected,
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginBadgeTone {
    Muted,
    Info,
    Warning,
    Success,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginBadge {
    pub label: String,
    #[serde(default = "default_badge_tone")]
    pub tone: PluginBadgeTone,
}

fn default_badge_tone() -> PluginBadgeTone {
    PluginBadgeTone::Muted
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginExternalLink {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub category: String,
    pub icon: String,
    pub description: String,
    pub capabilities: Vec<PluginCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    #[serde(default)]
    pub removable: bool,
    #[serde(default)]
    pub config_schema: Vec<PluginConfigField>,
    /// `"builtin"` | `"custom"` | `"market"` | `"external"`
    #[serde(default = "default_origin")]
    pub origin: String,
    /// SOP pack IDs that compose this atomic plugin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sops: Vec<String>,
    /// Declared tools (`allowed-tools` / `required_tools`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// Deterministic helper scripts under `scripts/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<String>,
    #[serde(default)]
    pub has_skill_doc: bool,
    #[serde(default)]
    pub has_remote_service: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginStatusSnapshot {
    pub enabled: bool,
    pub configured: bool,
    pub credential_saved: bool,
    pub connected: bool,
    pub detected: bool,
    pub tone: PluginTone,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub badges: Vec<PluginBadge>,
    #[serde(default)]
    pub attention_count: usize,
    #[serde(default)]
    pub quick_enable_supported: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_links: Vec<PluginExternalLink>,
    /// Non-secret configuration values for form hydration; secrets MUST NEVER appear here.
    #[serde(default)]
    pub config_values: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginRecord {
    pub manifest: PluginManifest,
    pub status: PluginStatusSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_body: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginSummaryStats {
    pub total: usize,
    pub enabled: usize,
    pub online: usize,
    pub attention_total: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdatePluginConfigRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub values: BTreeMap<String, Value>,
}

/// Wire manifest format served by Layer-2 external plugin services at
/// `GET /.well-known/astmora-plugin.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExternalServiceManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default = "default_ext_version")]
    pub version: String,
    #[serde(default = "default_ext_category")]
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub health_url: Option<String>,
    #[serde(default)]
    pub mcp_url: Option<String>,
    #[serde(default)]
    pub auth_type: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
    #[serde(default)]
    pub prompt_hint: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
}

fn default_schema_version() -> u32 {
    PLUGIN_PROTOCOL_SCHEMA_VERSION
}

fn default_ext_version() -> String {
    "1.0.0".to_owned()
}

fn default_ext_category() -> String {
    "extension".to_owned()
}

fn default_origin() -> String {
    "external".to_owned()
}

fn default_branch() -> String {
    "main".to_owned()
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertSkillPluginRequest {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub config_schema: Vec<PluginConfigField>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginMarketSource {
    pub id: String,
    pub name: String,
    pub location: String,
    #[serde(default = "default_branch")]
    pub branch: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketPluginEntry {
    pub id: String,
    pub source_id: String,
    pub source_name: String,
    pub name: String,
    pub version: String,
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub has_config_schema: bool,
    #[serde(default)]
    pub has_adapter: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_sha256: Option<String>,
    #[serde(default)]
    pub trained_target_count: usize,
    #[serde(default)]
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketSopEntry {
    pub id: String,
    pub source_id: String,
    pub source_name: String,
    pub name: String,
    pub version: String,
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub main_plugins: Vec<String>,
    #[serde(default)]
    pub fork_plugins: Vec<String>,
    #[serde(default)]
    pub requires_plugins: Vec<String>,
    #[serde(default)]
    pub missing_plugins: Vec<String>,
    #[serde(default)]
    pub installed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketBlueprintEntry {
    pub id: String,
    pub source_id: String,
    pub source_name: String,
    pub name: String,
    pub version: String,
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub requires_sops: Vec<String>,
    #[serde(default)]
    pub requires_plugins: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub installed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginMarketResponse {
    pub sources: Vec<PluginMarketSource>,
    pub plugins: Vec<MarketPluginEntry>,
    pub sops: Vec<MarketSopEntry>,
    pub blueprints: Vec<MarketBlueprintEntry>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct InstallMarketItemRequest {
    #[serde(default)]
    pub source_id: Option<String>,
    pub id: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AddMarketSourceRequest {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub location: String,
    #[serde(default)]
    pub branch: Option<String>,
}
