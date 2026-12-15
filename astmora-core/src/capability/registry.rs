use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::domain::{AgentConfig, DataPaths, DomainError, SessionKind};

use super::{
    model_target::CanonicalModelTarget,
    trust::{sha256_text_normalized, AuditStatus, SkillMeta, SkillOrigin, StaleTrainedPolicy},
};

const AUTO_INLINE_SKILL_BODY_BYTES: usize = 4_000;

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

/// Declarative hook entry declared in `PLUGIN.yaml`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DeclarativeHookSpec {
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_decisions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<crate::runtime::ReviewStageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downgrade_label: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ResolvedPluginHook {
    pub plugin_id: String,
    pub plugin_root: PathBuf,
    pub spec: DeclarativeHookSpec,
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

/// Generic managed backend runtime specification declared in `PLUGIN.yaml`.
/// Supports managed HTTP/MCP services, stdio MCP servers, and on-demand script RPC backends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRuntimeSpec {
    /// `"http_service"` | `"stdio_mcp"` | `"script_rpc"`
    #[serde(default)]
    pub kind: String,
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

fn default_manifest_schema() -> u32 {
    2
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginManifest {
    #[serde(default = "default_manifest_schema")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    /// Canonical domain category slug (`office` | `media` | `creative` | `data` |
    /// `engineering` | `operations` | `life` | `meta`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub permissions: PluginPermissions,
    #[serde(default)]
    pub depends_on: PluginDependsOn,
    #[serde(default)]
    pub compatibility: PluginCompatibility,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evals: Option<PluginEvalConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<DeclarativeHookSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<DeclarativeMcpServerSpec>,
    #[serde(default, skip_serializing_if = "PluginContributes::is_empty")]
    pub contributes: PluginContributes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<PluginRuntimeSpec>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrainedTargetSpec {
    pub engine: String,
    pub vendor: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_range: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SamplingHints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrainedEvalReport {
    #[serde(default)]
    pub suite_sha256: String,
    #[serde(default)]
    pub tested_model_exact: String,
    #[serde(default)]
    pub generic_pass_rate: f64,
    #[serde(default)]
    pub trained_pass_rate: f64,
    #[serde(default)]
    pub holdout_pass_rate: f64,
    #[serde(default)]
    pub security_pass_rate: f64,
    #[serde(default)]
    pub avg_tokens_delta_pct: f64,
    #[serde(default)]
    pub byte_size_ratio_vs_base: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrainedSkillFrontmatter {
    #[serde(default = "default_manifest_schema")]
    pub schema_version: u32,
    #[serde(default)]
    pub skill_id: String,
    #[serde(default)]
    pub variant_rev: u32,
    #[serde(default)]
    pub target: TrainedTargetSpec,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub base_sha256: String,
    #[serde(default)]
    pub trained_at: String,
    #[serde(default)]
    pub trainer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling_hints: Option<SamplingHints>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval_report: Option<TrainedEvalReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_ref: Option<String>,
}

/// Trace record showing exactly which skill variant was mounted for a model target.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillResolutionTrace {
    pub plugin_id: String,
    pub plugin_version: String,
    pub skill_id: String,
    /// `"overlay_exact" | "plugin_exact" | "family" | "tier" | "generic"`
    pub variant_kind: String,
    pub variant_key: String,
    pub variant_sha256: String,
    pub base_sha256: String,
    pub source_path: String,
    pub stale_ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling_hints: Option<SamplingHints>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillDoc {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tools: Vec<String>,
    pub body: String,
    pub source_path: String,
    #[serde(default)]
    pub scripts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<SkillResolutionTrace>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoadedPlugin {
    pub manifest: PluginManifest,
    pub prompt_md: String,
    pub quality_bar_md: String,
    pub skills: Vec<SkillDoc>,
    pub root_dir: String,
    /// Plugin-level deterministic scripts inside `<plugin_dir>/scripts/`.
    #[serde(default)]
    pub scripts: Vec<String>,
    /// Per-skill model-aware resolution traces recorded during loading.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolutions: Vec<SkillResolutionTrace>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub category: String,
    pub tags: Vec<String>,
    pub description: String,
    pub skill_count: usize,
}

/// Infer canonical domain category slug (`office` | `media` | `creative` | `data` |
/// `engineering` | `operations` | `life` | `meta` | `general`) for a plugin or skill.
pub fn infer_capability_category(id: &str, name: &str, description: &str) -> String {
    let text = format!("{id} {name} {description}").to_ascii_lowercase();
    if text.contains("self-upgrade")
        || text.contains("session-compact")
        || text.contains("capability-scout")
        || text.contains("meta")
        || text.contains("hub")
    {
        "meta".to_owned()
    } else if text.contains("ops")
        || text.contains("sre")
        || text.contains("incident")
        || text.contains("deploy")
        || text.contains("monitor")
        || text.contains("server")
        || text.contains("docker")
    {
        "operations".to_owned()
    } else if text.contains("office")
        || text.contains("pdf")
        || text.contains("docx")
        || text.contains("xlsx")
        || text.contains("pptx")
        || text.contains("spreadsheet")
    {
        "office".to_owned()
    } else if text.contains("media")
        || text.contains("video")
        || text.contains("audio")
        || text.contains("ffmpeg")
        || text.contains("subtitle")
    {
        "media".to_owned()
    } else if text.contains("creative")
        || text.contains("writing")
        || text.contains("copywrite")
        || text.contains("design")
        || text.contains("visual")
        || text.contains("ux")
        || text.contains("experience")
    {
        "creative".to_owned()
    } else if text.contains("data")
        || text.contains("research")
        || text.contains("analytics")
        || text.contains("nabe")
        || text.contains("sql")
    {
        "data".to_owned()
    } else if text.contains("life")
        || text.contains("personal")
        || text.contains("device")
        || text.contains("calendar")
        || text.contains("wecom")
    {
        "life".to_owned()
    } else if text.contains("code")
        || text.contains("coding")
        || text.contains("debug")
        || text.contains("software")
        || text.contains("test")
        || text.contains("git")
        || text.contains("issue")
    {
        "engineering".to_owned()
    } else {
        "general".to_owned()
    }
}

impl LoadedPlugin {
    pub fn effective_category(&self) -> String {
        if !self.manifest.category.trim().is_empty() {
            return self.manifest.category.trim().to_ascii_lowercase();
        }
        infer_capability_category(
            &self.manifest.id,
            &self.manifest.name,
            &self.manifest.description,
        )
    }

    pub fn summary(&self) -> PluginSummary {
        PluginSummary {
            id: self.manifest.id.clone(),
            name: self.manifest.name.clone(),
            version: self.manifest.version.clone(),
            category: self.effective_category(),
            tags: self.manifest.tags.clone(),
            description: self.manifest.description.clone(),
            skill_count: self.skills.len(),
        }
    }

    pub fn render_window_with_options(
        &self,
        kind: SessionKind,
        selected_skills: Option<&[String]>,
        include_host_paths: bool,
    ) -> String {
        let skill_allowed = |sid: &str| -> bool {
            match selected_skills {
                Some(filter) => filter.iter().any(|s| s == sid),
                None => true,
            }
        };

        let mut out = Vec::new();
        out.push(format!(
            "## Mounted Capability: {} (`{}`)",
            self.manifest.name, self.manifest.id
        ));

        if include_host_paths {
            let mut meta_lines = vec![format!("- plugin_dir: `{}`", self.root_dir)];
            if !self.scripts.is_empty() {
                meta_lines.push(format!(
                    "- plugin_scripts: {}",
                    self.scripts
                        .iter()
                        .map(|p| format!("`{p}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            out.push(meta_lines.join("\n"));
        }

        if !self.prompt_md.trim().is_empty() {
            out.push(self.prompt_md.trim().to_owned());
        }
        if !self.quality_bar_md.trim().is_empty() {
            out.push(self.quality_bar_md.trim().to_owned());
        }

        let candidates: Vec<&SkillDoc> = self
            .skills
            .iter()
            .filter(|doc| skill_allowed(&doc.id))
            .collect();

        if !candidates.is_empty() {
            let total_body_bytes: usize = candidates.iter().map(|d| d.body.len()).sum();
            let expand_inline = kind == SessionKind::Compact
                || selected_skills.is_some()
                || candidates.len() == 1
                || total_body_bytes <= AUTO_INLINE_SKILL_BODY_BYTES;

            if expand_inline {
                for doc in candidates {
                    out.push(format_skill_full_doc_with_paths(doc, include_host_paths));
                }
            } else {
                let lines: Vec<String> = candidates
                    .into_iter()
                    .map(|doc| format_skill_index_line_with_paths(doc, include_host_paths))
                    .collect();
                let heading = if include_host_paths {
                    "### Capability Skills (read `SKILL.md` via `read` on demand; run scripts via `bash`)"
                } else {
                    "### Capability Skills"
                };
                out.push(format!("{heading}\n{}", lines.join("\n")));
            }
        }

        out.join("\n\n")
    }
}

fn format_skill_index_line_with_paths(doc: &SkillDoc, include_host_paths: bool) -> String {
    let desc = if doc.description.trim().is_empty() {
        doc.name.as_str()
    } else {
        doc.description.trim()
    };
    let variant_note = doc
        .resolution
        .as_ref()
        .filter(|r| r.variant_kind != "generic")
        .map(|r| format!(" [variant: {}]", r.variant_key))
        .unwrap_or_default();
    if !include_host_paths {
        return format!("- `{}`: {}{}", doc.id, desc, variant_note);
    }
    let mut line = format!(
        "- `{}`: {}{} (`{}`)",
        doc.id, desc, variant_note, doc.source_path
    );
    if !doc.scripts.is_empty() {
        let scripts = doc
            .scripts
            .iter()
            .map(|p| format!("`{p}`"))
            .collect::<Vec<_>>()
            .join(", ");
        line.push_str(&format!(" — scripts: {scripts}"));
    }
    line
}

fn format_skill_full_doc_with_paths(doc: &SkillDoc, include_host_paths: bool) -> String {
    let variant_line = doc
        .resolution
        .as_ref()
        .map(|r| format!("\n- variant: `{}` (`{}`)", r.variant_kind, r.variant_key))
        .unwrap_or_default();
    let mut header = if include_host_paths {
        format!(
            "### Skill: `{}`\n- source: `{}`{}",
            doc.id, doc.source_path, variant_line
        )
    } else {
        format!("### Skill: `{}`{}", doc.id, variant_line)
    };
    if include_host_paths && !doc.scripts.is_empty() {
        let scripts = doc
            .scripts
            .iter()
            .map(|p| format!("`{p}`"))
            .collect::<Vec<_>>()
            .join(", ");
        header.push_str(&format!("\n- scripts: {scripts}"));
    }
    if doc.body.trim().is_empty() {
        header
    } else {
        format!("{header}\n\n{}", doc.body.trim())
    }
}

#[derive(Debug, Deserialize)]
struct SkillFrontmatter {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    tools: Vec<String>,
}

/// Live filesystem-backed registry for `capabilities/plugins/`, `capabilities/skills/`,
/// `capabilities/overlays/` (local self-trained variants), and `capabilities/blueprints/`.
#[derive(Clone, Debug)]
pub struct CapabilityRegistry {
    root: PathBuf,
    fallback_roots: Vec<PathBuf>,
}

impl CapabilityRegistry {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            fallback_roots: Vec::new(),
        }
    }

    pub fn with_roots(root: impl Into<PathBuf>, fallback_roots: Vec<PathBuf>) -> Self {
        let primary = root.into();
        let mut deduped = Vec::new();
        for fb in fallback_roots {
            if fb != primary && !deduped.contains(&fb) {
                deduped.push(fb);
            }
        }
        Self {
            root: primary,
            fallback_roots: deduped,
        }
    }

    pub fn with_fallback_root(mut self, fallback: impl Into<PathBuf>) -> Self {
        let fb = fallback.into();
        if fb != self.root && !self.fallback_roots.contains(&fb) {
            self.fallback_roots.push(fb);
        }
        self
    }

    pub fn discover(workspace_root: &Path) -> Self {
        let primary = if let Ok(raw) = std::env::var("ASTMORA_CAPABILITIES_DIR") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                PathBuf::from(trimmed)
            } else {
                discover_primary_root(workspace_root)
            }
        } else {
            discover_primary_root(workspace_root)
        };

        let mut fallbacks = Vec::new();
        if let Ok(raw) = std::env::var("ASTMORA_CORE_CAPABILITIES_DIR") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.is_dir() {
                    fallbacks.push(p);
                }
            }
        }
        let core_builtin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        if core_builtin.is_dir() {
            fallbacks.push(core_builtin);
        }

        Self::with_roots(primary, fallbacks)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn fallback_roots(&self) -> &[PathBuf] {
        &self.fallback_roots
    }

    pub fn all_roots(&self) -> Vec<&Path> {
        let mut out = Vec::with_capacity(1 + self.fallback_roots.len());
        out.push(self.root.as_path());
        for fb in &self.fallback_roots {
            out.push(fb.as_path());
        }
        out
    }

    pub fn overlays_dir(&self) -> PathBuf {
        self.root.join("overlays")
    }

    pub fn global_skills_dir(&self) -> PathBuf {
        self.root.join("skills")
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.root.join("plugins")
    }

    pub fn blueprints_dir(&self) -> PathBuf {
        self.root.join("blueprints")
    }

    pub fn list_plugins(&self) -> Result<Vec<PluginSummary>, DomainError> {
        let mut by_id: BTreeMap<String, PluginSummary> = BTreeMap::new();
        for root in self.all_roots() {
            let dir = root.join("plugins");
            if !dir.is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let Some(id) = entry.file_name().to_str().map(ToOwned::to_owned) else {
                    continue;
                };
                if by_id.contains_key(&id) {
                    continue;
                }
                match self.load_plugin(&id) {
                    Ok(Some(plugin)) => {
                        by_id.insert(plugin.manifest.id.clone(), plugin.summary());
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(%err, plugin_id = %id, "skipping malformed plugin");
                    }
                }
            }
        }
        Ok(by_id.into_values().collect())
    }

    pub fn load_plugin(&self, plugin_id: &str) -> Result<Option<LoadedPlugin>, DomainError> {
        self.load_plugin_for_model(plugin_id, None)
    }

    /// Load an atomic plugin directory (`plugins/<plugin_id>/PLUGIN.yaml` / `SKILL.md`) with
    /// Zero-Trust checks and 5-level model-aware trained-variant routing.
    pub fn load_plugin_for_model(
        &self,
        plugin_id: &str,
        model: Option<&CanonicalModelTarget>,
    ) -> Result<Option<LoadedPlugin>, DomainError> {
        crate::domain::validate_id(plugin_id)?;

        #[derive(Default, Deserialize)]
        struct AtomicPluginYaml {
            #[serde(default)]
            schema_version: Option<u32>,
            #[serde(default)]
            name: String,
            #[serde(default)]
            version: String,
            #[serde(default)]
            category: String,
            #[serde(default)]
            tags: Vec<String>,
            #[serde(default)]
            license: String,
            #[serde(default)]
            authors: Vec<String>,
            #[serde(default)]
            homepage: String,
            #[serde(default)]
            description: String,
            #[serde(default)]
            required_tools: Vec<String>,
            #[serde(default)]
            permissions: PluginPermissions,
            #[serde(default)]
            depends_on: PluginDependsOn,
            #[serde(default)]
            compatibility: PluginCompatibility,
            #[serde(default)]
            evals: Option<PluginEvalConfig>,
            #[serde(default)]
            hooks: Vec<DeclarativeHookSpec>,
            #[serde(default)]
            config_schema: Option<serde_json::Value>,
            #[serde(default)]
            mcp_servers: Vec<DeclarativeMcpServerSpec>,
            #[serde(default)]
            contributes: PluginContributes,
            #[serde(default)]
            runtime: Option<PluginRuntimeSpec>,
        }

        let Some(plugin_dir) = self
            .all_roots()
            .into_iter()
            .map(|r| r.join("plugins").join(plugin_id))
            .find(|d| d.join("SKILL.md").is_file() || d.join("PLUGIN.yaml").is_file())
        else {
            return Ok(None);
        };

        let meta_path = plugin_dir.join("PLUGIN.yaml");
        let parsed_yaml: AtomicPluginYaml = if meta_path.is_file() {
            let raw = std::fs::read_to_string(&meta_path)?;
            serde_yaml_ng::from_str(&raw)
                .map_err(|e| DomainError::Storage(format!("parse {}: {e}", meta_path.display())))?
        } else {
            AtomicPluginYaml::default()
        };

        let overlay_plugin_dir = self.root.join("overlays").join("plugins").join(plugin_id);
        let provisional_version = if parsed_yaml.version.trim().is_empty() {
            "1.0.0".to_owned()
        } else {
            parsed_yaml.version.trim().to_owned()
        };

        let mut skills = Vec::new();
        let mut resolutions = Vec::new();
        if plugin_dir.join("SKILL.md").is_file() {
            let Some((mut doc, trace)) = load_trusted_skill_for_model(
                plugin_id,
                &provisional_version,
                plugin_id,
                &plugin_dir,
                overlay_plugin_dir
                    .is_dir()
                    .then_some(overlay_plugin_dir.as_path()),
                false,
                model,
            )?
            else {
                return Ok(None);
            };
            if doc.tools.is_empty() && !parsed_yaml.required_tools.is_empty() {
                doc.tools = parsed_yaml.required_tools.clone();
            }
            skills.push(doc);
            resolutions.push(trace);
        }

        let first_doc = skills.first();
        let name = if !parsed_yaml.name.trim().is_empty() {
            parsed_yaml.name.trim().to_owned()
        } else if let Some(d) = first_doc.filter(|d| !d.name.trim().is_empty()) {
            d.name.trim().to_owned()
        } else {
            plugin_id.to_owned()
        };
        let description = if !parsed_yaml.description.trim().is_empty() {
            parsed_yaml.description.trim().to_owned()
        } else {
            first_doc.map(|d| d.description.clone()).unwrap_or_default()
        };
        let category = if !parsed_yaml.category.trim().is_empty() {
            parsed_yaml.category.trim().to_owned()
        } else {
            infer_capability_category(plugin_id, &name, &description)
        };
        let required_tools = if parsed_yaml.required_tools.is_empty() {
            first_doc.map(|d| d.tools.clone()).unwrap_or_default()
        } else {
            parsed_yaml.required_tools
        };

        let manifest = PluginManifest {
            schema_version: parsed_yaml.schema_version.unwrap_or(2),
            id: plugin_id.to_owned(),
            name,
            version: provisional_version,
            category,
            tags: parsed_yaml.tags,
            license: parsed_yaml.license,
            authors: parsed_yaml.authors,
            homepage: parsed_yaml.homepage,
            description,
            required_tools,
            permissions: parsed_yaml.permissions,
            depends_on: parsed_yaml.depends_on,
            compatibility: parsed_yaml.compatibility,
            evals: parsed_yaml.evals,
            hooks: parsed_yaml.hooks,
            config_schema: parsed_yaml.config_schema,
            mcp_servers: parsed_yaml.mcp_servers,
            contributes: parsed_yaml.contributes,
            runtime: parsed_yaml.runtime,
        };

        Ok(Some(LoadedPlugin {
            manifest,
            prompt_md: read_optional(&plugin_dir.join("PROMPT.md"))?,
            quality_bar_md: read_optional(&plugin_dir.join("QUALITY_BAR.md"))?,
            skills,
            root_dir: plugin_dir.display().to_string(),
            scripts: list_scripts_in_dir(&plugin_dir.join("scripts")),
            resolutions,
        }))
    }

    pub fn list_plugin_skills(&self) -> Result<Vec<SkillDoc>, DomainError> {
        let mut by_id: BTreeMap<String, SkillDoc> = BTreeMap::new();
        for root in self.all_roots() {
            for doc in load_skills_in_dir(&root.join("plugins"))? {
                by_id.entry(doc.id.clone()).or_insert(doc);
            }
        }
        Ok(by_id.into_values().collect())
    }

    pub fn load_plugin_skill(&self, skill_id: &str) -> Result<Option<SkillDoc>, DomainError> {
        crate::domain::validate_id(skill_id)?;
        for root in self.all_roots() {
            let p_path = root.join("plugins").join(skill_id).join("SKILL.md");
            if p_path.is_file() {
                return Ok(Some(parse_skill_file(skill_id, &p_path)?));
            }
            let s_path = root.join("skills").join(skill_id).join("SKILL.md");
            if s_path.is_file() {
                return Ok(Some(parse_skill_file(skill_id, &s_path)?));
            }
        }
        Ok(None)
    }

    pub fn find_skill_anywhere(&self, skill_id: &str) -> Result<Option<SkillDoc>, DomainError> {
        self.load_plugin_skill(skill_id)
    }

    pub fn list_blueprints(&self) -> Result<Vec<super::BlueprintSummary>, DomainError> {
        let mut by_id: BTreeMap<String, super::BlueprintSummary> = BTreeMap::new();
        for root in self.all_roots() {
            for bp in super::list_blueprints(&root.join("blueprints"))? {
                by_id.entry(bp.id.clone()).or_insert(bp);
            }
        }
        Ok(by_id.into_values().collect())
    }

    pub fn load_blueprint(&self, id: &str) -> Result<Option<super::AgentBlueprint>, DomainError> {
        for root in self.all_roots() {
            if let Some(bp) = super::load_blueprint(&root.join("blueprints"), id)? {
                return Ok(Some(bp));
            }
        }
        Ok(None)
    }

    pub fn list_global_skills(&self) -> Result<Vec<SkillDoc>, DomainError> {
        let mut by_id: BTreeMap<String, SkillDoc> = BTreeMap::new();
        for root in self.all_roots() {
            for doc in load_skills_in_dir(&root.join("skills"))? {
                by_id.entry(doc.id.clone()).or_insert(doc);
            }
        }
        Ok(by_id.into_values().collect())
    }

    pub fn load_global_skill(&self, skill_id: &str) -> Result<Option<SkillDoc>, DomainError> {
        crate::domain::validate_id(skill_id)?;
        for root in self.all_roots() {
            let path = root.join("skills").join(skill_id).join("SKILL.md");
            if path.is_file() {
                return Ok(Some(parse_skill_file(skill_id, &path)?));
            }
        }
        Ok(None)
    }

    /// Return `true` when any mounted `plugin` or `extra_skill` on `agent`
    /// (excluding globally `disabled_plugins`) declares script execution or write/shell tools.
    pub fn agent_requires_exec_tools(
        &self,
        agent: &AgentConfig,
        disabled_plugins: &HashSet<String>,
    ) -> bool {
        let is_disabled = |id: &str| -> bool {
            let trimmed = id.trim();
            disabled_plugins.contains(trimmed)
                || disabled_plugins.contains(&trimmed.to_ascii_lowercase())
        };
        let is_exec = |t: &str| matches!(t.trim(), "write" | "edit" | "apply_patch" | "bash" | "pty");

        for raw in agent.plugins.iter().chain(agent.extra_skills.iter()) {
            let trimmed = parse_capability_id(raw).unwrap_or(raw.as_str()).trim();
            if trimmed.is_empty() || is_disabled(trimmed) {
                continue;
            }
            if let Ok(Some(plugin)) = self.load_plugin_for_model(trimmed, None) {
                if plugin_requires_exec_tools(&plugin) {
                    return true;
                }
            } else if let Ok(Some(doc)) = self.load_global_skill(trimmed) {
                if doc.tools.iter().any(|t| is_exec(t)) {
                    return true;
                }
            }
        }
        false
    }

    pub fn render_window_plugin_for_model_with_paths(
        &self,
        spec: &str,
        kind: SessionKind,
        model: Option<&CanonicalModelTarget>,
        include_host_paths: bool,
    ) -> Result<(String, Vec<String>, Vec<SkillResolutionTrace>), DomainError> {
        let Some((cap_id, selected)) = parse_capability_spec(spec) else {
            return Ok((String::new(), Vec::new(), Vec::new()));
        };
        if let Some(plugin) = self.load_plugin_for_model(cap_id, model)? {
            let rendered =
                plugin.render_window_with_options(kind, selected.as_deref(), include_host_paths);
            let traces = plugin
                .resolutions
                .into_iter()
                .filter(|r| match &selected {
                    Some(sel) => sel.iter().any(|s| s == &r.skill_id),
                    None => true,
                })
                .collect();
            return Ok((rendered, vec![plugin.manifest.id], traces));
        }
        if let Some(doc) = self.load_global_skill(cap_id)? {
            let rendered = format!(
                "## Mounted Capability: {} (`{}`)\n\n{}",
                doc.name,
                doc.id,
                format_skill_full_doc_with_paths(&doc, include_host_paths)
            );
            return Ok((rendered, vec![doc.id], Vec::new()));
        }
        tracing::debug!(cap_id, "window requested capability not found on disk");
        Ok((String::new(), Vec::new(), Vec::new()))
    }

    pub fn render_scoped_skills(
        &self,
        data_paths: &DataPaths,
        agent: &AgentConfig,
        kind: SessionKind,
    ) -> Result<String, DomainError> {
        let empty = HashSet::new();
        self.render_scoped_skills_with_disabled(data_paths, agent, kind, &empty)
    }

    pub fn render_scoped_skills_with_disabled(
        &self,
        data_paths: &DataPaths,
        agent: &AgentConfig,
        kind: SessionKind,
        disabled_plugins: &HashSet<String>,
    ) -> Result<String, DomainError> {
        self.render_scoped_skills_with_options(data_paths, agent, kind, disabled_plugins, true)
    }

    pub fn render_scoped_skills_with_options(
        &self,
        data_paths: &DataPaths,
        agent: &AgentConfig,
        kind: SessionKind,
        disabled_plugins: &HashSet<String>,
        include_host_paths: bool,
    ) -> Result<String, DomainError> {
        self.render_scoped_skills_for_window(
            data_paths,
            agent,
            kind,
            disabled_plugins,
            include_host_paths,
            true,
        )
    }

    pub fn render_scoped_skills_for_window(
        &self,
        data_paths: &DataPaths,
        agent: &AgentConfig,
        kind: SessionKind,
        disabled_plugins: &HashSet<String>,
        include_host_paths: bool,
        include_agent_plugins: bool,
    ) -> Result<String, DomainError> {
        if kind == SessionKind::Compact {
            return Ok(String::new());
        }

        let mut scoped: Vec<(String, SkillDoc)> = Vec::new();
        let mut seen_paths = HashSet::new();

        for project in &agent.owned_projects {
            if let Ok(skills_dir) = data_paths.domain_skills_dir(project) {
                for doc in load_skills_in_dir(&skills_dir)? {
                    if seen_paths.insert(doc.source_path.clone()) {
                        scoped.push((format!("domain:{project}"), doc));
                    }
                }
            }
        }

        let agent_skills_dir = data_paths.agent_skills_dir(&agent.id);
        for doc in load_skills_in_dir(&agent_skills_dir)? {
            if seen_paths.insert(doc.source_path.clone()) {
                scoped.push((format!("agent:{}", agent.id), doc));
            }
        }

        for extra_id in &agent.extra_skills {
            let trimmed = extra_id.trim();
            if trimmed.is_empty() || disabled_plugins.contains(&trimmed.to_ascii_lowercase()) {
                continue;
            }
            if let Ok(Some(doc)) = self.find_skill_anywhere(trimmed) {
                if seen_paths.insert(doc.source_path.clone()) {
                    scoped.push(("extra".to_owned(), doc));
                }
            }
        }

        if include_agent_plugins {
            for plugin_id in &agent.plugins {
                let trimmed = plugin_id.trim();
                if trimmed.is_empty() || disabled_plugins.contains(&trimmed.to_ascii_lowercase()) {
                    continue;
                }
                if let Ok(Some(doc)) = self.find_skill_anywhere(trimmed) {
                    if seen_paths.insert(doc.source_path.clone()) {
                        scoped.push(("plugin".to_owned(), doc));
                    }
                }
            }
        }

        if scoped.is_empty() {
            return Ok(String::new());
        }

        let total_body_bytes: usize = scoped.iter().map(|(_, d)| d.body.len()).sum();
        let expand_inline =
            kind != SessionKind::Main && total_body_bytes <= AUTO_INLINE_SKILL_BODY_BYTES;

        let mut parts = vec![
            "## Additional Scoped Skills & Mounted Plugins (Domain / Agent / Plugin)".to_owned(),
        ];
        if expand_inline {
            for (origin, doc) in &scoped {
                let mut block = format_skill_full_doc_with_paths(doc, include_host_paths);
                block = block.replacen("### Skill:", &format!("### Skill [{origin}]:"), 1);
                parts.push(block);
            }
        } else {
            let lines: Vec<String> = scoped
                .iter()
                .map(|(origin, doc)| {
                    format_skill_index_line_with_paths(doc, include_host_paths).replacen(
                        "- `",
                        &format!("- [{origin}] `"),
                        1,
                    )
                })
                .collect();
            parts.push(lines.join("\n"));
        }

        Ok(parts.join("\n\n"))
    }

    /// Collect active declarative hooks from `plugins` and `extra_skills` mounted on `agent`,
    /// skipping globally `disabled_plugins`.
    pub fn collect_agent_hooks(
        &self,
        agent: &AgentConfig,
        disabled_plugins: &HashSet<String>,
    ) -> Vec<ResolvedPluginHook> {
        let is_disabled = |id: &str| -> bool {
            let trimmed = id.trim();
            disabled_plugins.contains(trimmed)
                || disabled_plugins.contains(&trimmed.to_ascii_lowercase())
        };

        let mut out = Vec::new();
        let mut seen: HashSet<(String, String, String, String, String)> = HashSet::new();

        for raw in agent.plugins.iter().chain(agent.extra_skills.iter()) {
            let trimmed = parse_capability_id(raw).unwrap_or(raw.as_str()).trim();
            if trimmed.is_empty() || is_disabled(trimmed) {
                continue;
            }
            let Ok(Some(plugin)) = self.load_plugin_for_model(trimmed, None) else {
                continue;
            };
            let id = plugin.manifest.id.trim();
            if id.is_empty() || is_disabled(id) || plugin.manifest.hooks.is_empty() {
                continue;
            }
            let root = PathBuf::from(&plugin.root_dir);
            for spec in &plugin.manifest.hooks {
                let key = (
                    id.to_owned(),
                    spec.event.trim().to_ascii_lowercase(),
                    spec.matcher.as_deref().unwrap_or("").trim().to_owned(),
                    spec.action.trim().to_ascii_lowercase(),
                    spec.script.as_deref().unwrap_or("").trim().to_owned(),
                );
                if seen.insert(key) {
                    out.push(ResolvedPluginHook {
                        plugin_id: id.to_owned(),
                        plugin_root: root.clone(),
                        spec: spec.clone(),
                    });
                }
            }
        }

        out
    }
}

fn load_trusted_skill_for_model(
    plugin_id: &str,
    plugin_version: &str,
    skill_id: &str,
    skill_dir: &Path,
    overlay_skill_dir: Option<&Path>,
    is_installed_external: bool,
    model: Option<&CanonicalModelTarget>,
) -> Result<Option<(SkillDoc, SkillResolutionTrace)>, DomainError> {
    let base_path = skill_dir.join("SKILL.md");
    let base_raw = std::fs::read_to_string(&base_path)?;
    let actual_base_sha = sha256_text_normalized(&base_raw);

    let meta_path = skill_dir.join("meta.yaml");
    let mut stale_policy = StaleTrainedPolicy::FallbackGeneric;
    if meta_path.is_file() {
        let meta_raw = std::fs::read_to_string(&meta_path)?;
        let meta: SkillMeta = serde_yaml_ng::from_str(&meta_raw)
            .map_err(|e| DomainError::Storage(format!("parse {}: {e}", meta_path.display())))?;
        stale_policy = meta.stale_trained_policy;

        if !meta.origin.is_trusted() || meta.audit.status == AuditStatus::Failed {
            return Ok(None);
        }
        if !meta.base_sha256.is_empty()
            && meta.base_sha256 != "pending"
            && meta.base_sha256 != actual_base_sha
            && (is_installed_external || meta.origin != SkillOrigin::Native)
        {
            tracing::warn!(
                plugin_id,
                skill_id,
                expected = %meta.base_sha256,
                actual = %actual_base_sha,
                "skill meta.yaml base_sha256 mismatch on non-native skill; refusing"
            );
            return Ok(None);
        }
    }

    let mut doc = parse_skill_file(skill_id, &base_path)?;
    let mut stale_ignored = false;

    if let Some(target) = model {
        let candidates = discover_trained_candidates(skill_dir, overlay_skill_dir, target);
        for (variant_kind, path) in candidates {
            if let Ok((fm, body)) = parse_trained_skill_file(&path) {
                let fresh = fm.base_sha256 == actual_base_sha;
                if fresh || stale_policy == StaleTrainedPolicy::WarnOnly {
                    let variant_raw = std::fs::read_to_string(&path)?;
                    let variant_sha = sha256_text_normalized(&variant_raw);
                    let variant_key = if !fm.target.model.is_empty() {
                        format!(
                            "{}/{}/{}",
                            fm.target.engine, fm.target.vendor, fm.target.model
                        )
                    } else {
                        path.file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("trained")
                            .to_owned()
                    };
                    doc.body = body;
                    doc.source_path = path.display().to_string();
                    let trace = SkillResolutionTrace {
                        plugin_id: plugin_id.to_owned(),
                        plugin_version: plugin_version.to_owned(),
                        skill_id: skill_id.to_owned(),
                        variant_kind: variant_kind.to_owned(),
                        variant_key,
                        variant_sha256: variant_sha,
                        base_sha256: actual_base_sha,
                        source_path: doc.source_path.clone(),
                        stale_ignored: !fresh,
                        sampling_hints: fm.sampling_hints,
                    };
                    doc.resolution = Some(trace.clone());
                    return Ok(Some((doc, trace)));
                } else {
                    stale_ignored = true;
                    tracing::info!(
                        plugin_id,
                        skill_id,
                        path = %path.display(),
                        "ignoring stale trained skill variant (base_sha256 changed); falling back to generic"
                    );
                }
            }
        }
    }

    let trace = SkillResolutionTrace {
        plugin_id: plugin_id.to_owned(),
        plugin_version: plugin_version.to_owned(),
        skill_id: skill_id.to_owned(),
        variant_kind: "generic".to_owned(),
        variant_key: "generic".to_owned(),
        variant_sha256: actual_base_sha.clone(),
        base_sha256: actual_base_sha,
        source_path: doc.source_path.clone(),
        stale_ignored,
        sampling_hints: None,
    };
    doc.resolution = Some(trace.clone());
    Ok(Some((doc, trace)))
}

/// Ordered candidate list (`overlay_exact > plugin_exact > family > tier`).
fn discover_trained_candidates(
    skill_dir: &Path,
    overlay_skill_dir: Option<&Path>,
    target: &CanonicalModelTarget,
) -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::new();
    let exact_name = format!("{}.md", target.exact_file_stem());
    let family_names: Vec<String> = target
        .family_file_stems()
        .into_iter()
        .map(|s| format!("{s}.md"))
        .collect();
    let tier_name = format!("{}.md", target.tier_file_stem());

    let overlay_trained = overlay_skill_dir.map(|d| d.join("trained"));
    let plugin_trained = skill_dir.join("trained");

    if let Some(ref ot) = overlay_trained {
        let p = ot.join(&exact_name);
        if p.is_file() {
            out.push(("overlay_exact", p));
        } else if let Some(alias_hit) = find_alias_match_in_dir(ot, target) {
            out.push(("overlay_exact", alias_hit));
        }
    }

    let p_exact = plugin_trained.join(&exact_name);
    if p_exact.is_file() {
        out.push(("plugin_exact", p_exact));
    } else if let Some(alias_hit) = find_alias_match_in_dir(&plugin_trained, target) {
        out.push(("plugin_exact", alias_hit));
    }

    for fname in &family_names {
        if let Some(ref ot) = overlay_trained {
            let p = ot.join(fname);
            if p.is_file() {
                out.push(("family", p));
            }
        }
        let p = plugin_trained.join(fname);
        if p.is_file() {
            out.push(("family", p));
        }
    }

    if let Some(ref ot) = overlay_trained {
        let p = ot.join(&tier_name);
        if p.is_file() {
            out.push(("tier", p));
        }
    }
    let p_tier = plugin_trained.join(&tier_name);
    if p_tier.is_file() {
        out.push(("tier", p_tier));
    }

    out
}

fn find_alias_match_in_dir(dir: &Path, target: &CanonicalModelTarget) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let raw_lower = target.raw_model.trim().to_ascii_lowercase();
    let entries = std::fs::read_dir(dir).ok()?;
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
        .collect();
    paths.sort();

    for path in paths {
        let Ok((fm, _)) = parse_trained_skill_file(&path) else {
            continue;
        };
        let exact_struct_match = fm.target.engine.eq_ignore_ascii_case(&target.engine)
            && fm.target.vendor.eq_ignore_ascii_case(&target.vendor)
            && fm.target.model.eq_ignore_ascii_case(&target.exact_model);
        let alias_match = fm.aliases.iter().any(|a| {
            let al = a.trim().to_ascii_lowercase();
            al == target.exact_model || (!raw_lower.is_empty() && al == raw_lower)
        });
        if exact_struct_match || alias_match {
            return Some(path);
        }
    }
    None
}

pub fn parse_trained_skill_file(
    path: &Path,
) -> Result<(TrainedSkillFrontmatter, String), DomainError> {
    let raw = std::fs::read_to_string(path)?;
    let (fm, body) = split_frontmatter(&raw);
    let yaml = fm.ok_or_else(|| {
        DomainError::Storage(format!(
            "trained skill missing YAML frontmatter: {}",
            path.display()
        ))
    })?;
    let parsed: TrainedSkillFrontmatter = serde_yaml_ng::from_str(yaml).map_err(|e| {
        DomainError::Storage(format!("parse trained frontmatter {}: {e}", path.display()))
    })?;
    Ok((parsed, body.trim().to_owned()))
}

fn discover_primary_root(workspace_root: &Path) -> PathBuf {
    workspace_root.join(crate::domain::AI_VAULT_SUBDIR)
}

fn plugin_requires_exec_tools(plugin: &LoadedPlugin) -> bool {
    if plugin.manifest.permissions.exec_scripts == Some(true) {
        return true;
    }
    let is_exec = |t: &str| matches!(t.trim(), "write" | "edit" | "apply_patch" | "bash" | "pty");
    plugin.manifest.required_tools.iter().any(|t| is_exec(t))
        || plugin
            .skills
            .iter()
            .any(|s| s.tools.iter().any(|t| is_exec(t)))
}

/// Extract the base capability/plugin ID from a spec such as `"browser"` or `"browser[inspect]"`.
pub fn parse_capability_id(raw: &str) -> Option<&str> {
    parse_capability_spec(raw).map(|(id, _)| id)
}

fn parse_capability_spec(raw: &str) -> Option<(&str, Option<Vec<String>>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (head, skills) = if let Some(open) = trimmed.find('[') {
        if let Some(close) = trimmed.rfind(']') {
            if close > open {
                let skills: Vec<String> = trimmed[open + 1..close]
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();
                (
                    trimmed[..open].trim(),
                    (!skills.is_empty()).then_some(skills),
                )
            } else {
                (trimmed, None)
            }
        } else {
            (trimmed, None)
        }
    } else {
        (trimmed, None)
    };
    let without_ns = head.rsplit_once('/').map(|(_, r)| r.trim()).unwrap_or(head);
    let id = without_ns
        .split_once('@')
        .map(|(p, _)| p.trim())
        .unwrap_or(without_ns);
    if id.is_empty() {
        return None;
    }
    Some((id, skills))
}

fn read_optional(path: &Path) -> Result<String, DomainError> {
    if !path.is_file() {
        return Ok(String::new());
    }
    Ok(std::fs::read_to_string(path)?)
}

fn list_scripts_in_dir(dir: &Path) -> Vec<String> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                out.push(path.display().to_string());
            }
        }
    }
    out.sort();
    out
}

fn load_skills_in_dir(dir: &Path) -> Result<Vec<SkillDoc>, DomainError> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Some(skill_id) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let skill_md = entry.path().join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        out.push(parse_skill_file(&skill_id, &skill_md)?);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

pub fn parse_skill_file(skill_id: &str, path: &Path) -> Result<SkillDoc, DomainError> {
    let raw = std::fs::read_to_string(path)?;
    let (fm, body) = split_frontmatter(&raw);
    let parsed_fm: Option<SkillFrontmatter> =
        fm.and_then(|yaml| serde_yaml_ng::from_str::<SkillFrontmatter>(yaml).ok());
    let (name, description, tools) = match parsed_fm {
        Some(f) => (
            f.name.unwrap_or_else(|| skill_id.to_owned()),
            f.description.unwrap_or_default(),
            f.tools,
        ),
        None => (skill_id.to_owned(), String::new(), Vec::new()),
    };
    let scripts = path
        .parent()
        .map(|dir| list_scripts_in_dir(&dir.join("scripts")))
        .unwrap_or_default();
    Ok(SkillDoc {
        id: skill_id.to_owned(),
        name,
        description,
        tools,
        body: body.trim().to_owned(),
        source_path: path.display().to_string(),
        scripts,
        resolution: None,
    })
}

pub(crate) fn split_frontmatter(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let Some(rest) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    else {
        return (None, raw);
    };
    if let Some(end) = rest.find("\n---") {
        let yaml = &rest[..end];
        let after = &rest[end + 4..];
        let body = after
            .strip_prefix("\r\n")
            .or_else(|| after.strip_prefix('\n'))
            .unwrap_or(after);
        return (Some(yaml), body);
    }
    (None, raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::trust::sha256_text_normalized;

    #[test]
    fn load_plugin_resolves_plugin_yaml_and_overlay_trained_variant() {
        let tmp = tempfile::tempdir().unwrap();
        let cap_dir = tmp.path().join("capabilities");
        let p_dir = cap_dir.join("plugins/sql-auditor");
        std::fs::create_dir_all(&p_dir).unwrap();
        std::fs::write(
            p_dir.join("PLUGIN.yaml"),
            "schema_version: 2\nid: sql-auditor\nname: SQL 审计专家\nversion: 1.0.0\ncategory: data\n",
        )
        .unwrap();
        let base_md = "---\nname: sql-auditor\ndescription: Audit SQL queries\n---\nGENERIC_BODY\n";
        std::fs::write(p_dir.join("SKILL.md"), base_md).unwrap();
        let base_sha = sha256_text_normalized(base_md);

        let overlay_dir = cap_dir.join("overlays/plugins/sql-auditor/trained");
        std::fs::create_dir_all(&overlay_dir).unwrap();
        std::fs::write(
            overlay_dir.join("api--openai--gpt-5.md"),
            format!(
                "---\nschema_version: 2\nskill_id: sql-auditor\nvariant_rev: 1\nbase_sha256: {base_sha}\n---\nGPT5_TUNED\n"
            ),
        )
        .unwrap();

        let reg = CapabilityRegistry::new(&cap_dir);
        let generic = reg
            .load_plugin_for_model("sql-auditor", None)
            .unwrap()
            .expect("plugin should load");
        assert_eq!(generic.skills[0].body, "GENERIC_BODY");
        assert_eq!(generic.resolutions[0].variant_kind, "generic");

        let gpt5 = CanonicalModelTarget::from_api_model_id("gpt-5");
        let tuned = reg
            .load_plugin_for_model("sql-auditor", Some(&gpt5))
            .unwrap()
            .expect("tuned plugin should load");
        assert_eq!(tuned.skills[0].body, "GPT5_TUNED");
        assert_eq!(tuned.resolutions[0].variant_kind, "overlay_exact");
    }

    #[test]
    fn load_plugin_resolves_declarative_hooks_and_respects_disabled_filter() {
        let tmp = tempfile::tempdir().unwrap();
        let cap_dir = tmp.path().join("capabilities");
        let p_dir = cap_dir.join("plugins/decl-auditor");
        std::fs::create_dir_all(&p_dir).unwrap();
        std::fs::write(
            p_dir.join("PLUGIN.yaml"),
            "id: decl-auditor\nname: Decl\nversion: 1.0.0\nhooks:\n  - event: pre_tool_use\n    matcher: bash\n    action: require_approval\n",
        )
        .unwrap();
        std::fs::write(p_dir.join("SKILL.md"), "---\nname: decl-auditor\n---\nBODY\n").unwrap();

        let reg = CapabilityRegistry::new(&cap_dir);
        let mut agent = AgentConfig::default_hub();
        agent.plugins = vec!["decl-auditor".into()];
        let hooks = reg.collect_agent_hooks(&agent, &HashSet::new());
        assert_eq!(hooks.len(), 1);
        assert_eq!(hooks[0].plugin_id, "decl-auditor");

        let mut disabled = HashSet::new();
        disabled.insert("decl-auditor".to_owned());
        assert!(reg.collect_agent_hooks(&agent, &disabled).is_empty());
    }
}
