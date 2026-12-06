use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::domain::{AgentConfig, DataPaths, DomainError, SessionKind};

use super::{
    model_target::CanonicalModelTarget,
    pkg_mgr::load_locks,
    trust::{
        compute_tree_sha256, sha256_text_normalized, AuditStatus, SkillMeta, SkillOrigin,
        StaleTrainedPolicy,
    },
};

/// Max combined skill body size (bytes) auto-expanded inline when a whole capability pack
/// is mounted into a single-capability Fork window without an explicit `[skill]` subset.
const AUTO_INLINE_SKILL_BODY_BYTES: usize = 4_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackPermissions {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub filesystem_write: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_scripts: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeBinDep {
    pub name: String,
    #[serde(default)]
    pub check: String,
    #[serde(default)]
    pub min_version: String,
    #[serde(default)]
    pub install_hint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvKeyDep {
    pub name: String,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default)]
    pub purpose: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackDependsOn {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_bins: Vec<RuntimeBinDep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_keys: Vec<EnvKeyDep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_capabilities: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackCompatibility {
    #[serde(default)]
    pub min_core_version: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PackEvalConfig {
    #[serde(default)]
    pub suite: String,
    #[serde(default)]
    pub min_pass_rate: Option<f64>,
}

/// Declarative hook specification for Zero-Trust `PLUGIN.yaml` / `PACK.yaml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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

/// Active hook bound to its trusted plugin/pack root directory on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPluginHook {
    pub plugin_id: String,
    pub plugin_root: PathBuf,
    pub spec: DeclarativeHookSpec,
}

/// Declarative MCP server specification for Zero-Trust `PLUGIN.yaml` / `PACK.yaml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclarativeMcpServerSpec {
    pub name: String,
    #[serde(default)]
    pub transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_keys: Vec<String>,
}

fn default_true() -> bool {
    true
}

fn default_manifest_schema() -> u32 {
    1
}

/// Declarative manifest loaded from `capabilities/packs/<pack_id>/PACK.yaml`
/// (supports both v1 and v2 capability pack schemas with full backward compatibility).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PackManifest {
    #[serde(default = "default_manifest_schema")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    /// Domain taxonomy category (`office` | `media` | `creative` | `data` | `engineering` | `operations` | `life` | `meta`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub license: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub homepage: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, alias = "main_plugins")]
    pub main_skills: Vec<String>,
    #[serde(default, alias = "fork_plugins")]
    pub fork_skills: Vec<String>,
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub permissions: PackPermissions,
    #[serde(default)]
    pub depends_on: PackDependsOn,
    #[serde(default)]
    pub compatibility: PackCompatibility,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evals: Option<PackEvalConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<DeclarativeHookSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<DeclarativeMcpServerSpec>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrainedTargetSpec {
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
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

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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

/// Telemetry trace describing exactly which skill variant `astmora-core` loaded for a model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillResolutionTrace {
    pub pack_id: String,
    pub pack_version: String,
    pub skill_id: String,
    /// `"overlay_exact" | "pack_exact" | "family" | "tier" | "generic"`
    pub variant_kind: String,
    pub variant_key: String,
    pub variant_sha256: String,
    pub base_sha256: String,
    pub source_path: String,
    pub stale_ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling_hints: Option<SamplingHints>,
}

/// Open `SKILL.md` document (compatible with `agentskills.io` frontmatter + markdown body).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillDoc {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tools: Vec<String>,
    pub body: String,
    pub source_path: String,
    /// Deterministic helper scripts discovered under `<skill_dir>/scripts/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<SkillResolutionTrace>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LoadedPack {
    pub manifest: PackManifest,
    pub prompt_md: String,
    pub quality_bar_md: String,
    pub skills: Vec<SkillDoc>,
    pub root_dir: String,
    /// Pack-level deterministic helper scripts discovered under `<pack_dir>/scripts/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<String>,
    /// Per-skill model resolution traces for telemetry and diagnostics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolutions: Vec<SkillResolutionTrace>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PackSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub category: String,
    pub tags: Vec<String>,
    pub description: String,
    pub main_skills: Vec<String>,
    pub fork_skills: Vec<String>,
    pub skill_count: usize,
}

/// Infer canonical domain category for a capability pack when `PACK.yaml` omits `category`.
pub fn infer_pack_category(id: &str, name: &str, description: &str) -> String {
    let low_id = id.trim().to_ascii_lowercase();
    if matches!(
        low_id.as_str(),
        "capability-scout" | "self-upgrade" | "session-compact"
    ) {
        return "meta".to_owned();
    }
    let blob = format!("{id} {name} {description}").to_ascii_lowercase();
    if blob.contains("office") || blob.contains("办公") || blob.contains("docx") || blob.contains("xlsx") || blob.contains("pdf") {
        "office".to_owned()
    } else if blob.contains("media") || blob.contains("video") || blob.contains("ffmpeg") || blob.contains("视频") || blob.contains("音画") {
        "media".to_owned()
    } else if blob.contains("visual") || blob.contains("writing") || blob.contains("写作") || blob.contains("视觉") || blob.contains("设计") || blob.contains("绘画") {
        "creative".to_owned()
    } else if blob.contains("data") || blob.contains("duckdb") || blob.contains("research") || blob.contains("调研") || blob.contains("数据") || blob.contains("情报") {
        "data".to_owned()
    } else if blob.contains("ops") || blob.contains("triage") || blob.contains("运维") || blob.contains("告警") || blob.contains("browser") {
        "operations".to_owned()
    } else if blob.contains("life") || blob.contains("device") || blob.contains("生活") || blob.contains("手机") {
        "life".to_owned()
    } else if blob.contains("coding") || blob.contains("debug") || blob.contains("code-review") || blob.contains("编程") || blob.contains("代码") {
        "engineering".to_owned()
    } else {
        "general".to_owned()
    }
}

impl LoadedPack {
    pub fn effective_category(&self) -> String {
        if !self.manifest.category.trim().is_empty() {
            return self.manifest.category.trim().to_ascii_lowercase();
        }
        infer_pack_category(&self.manifest.id, &self.manifest.name, &self.manifest.description)
    }

    pub fn summary(&self) -> PackSummary {
        PackSummary {
            id: self.manifest.id.clone(),
            name: self.manifest.name.clone(),
            version: self.manifest.version.clone(),
            category: self.effective_category(),
            tags: self.manifest.tags.clone(),
            description: self.manifest.description.clone(),
            main_skills: self.manifest.main_skills.clone(),
            fork_skills: self.manifest.fork_skills.clone(),
            skill_count: self.skills.len(),
        }
    }

    /// Render the pack's full prompt template, quality bar, paths, and all skill bodies
    /// (used for `Compact` sessions and focused full-mount contexts).
    pub fn render_for_prompt(&self) -> String {
        self.render_window(SessionKind::Compact, None)
    }

    /// Lightweight director-level capability summary for `Main` sessions.
    pub fn render_main_index(&self, selected_skills: Option<&[String]>) -> String {
        self.render_main_with_options(selected_skills, true)
    }

    /// Lightweight director-level capability summary for `Main` sessions with explicit
    /// control over whether control-server filesystem paths are embedded.
    pub fn render_main_with_options(
        &self,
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
        let header = if self.manifest.description.trim().is_empty() {
            format!("### Capability: {} (`{}`)", self.manifest.name, self.manifest.id)
        } else {
            format!(
                "### Capability: {} (`{}`) — {}",
                self.manifest.name,
                self.manifest.id,
                self.manifest.description.trim()
            )
        };
        out.push(header);
        if !self.prompt_md.trim().is_empty() {
            out.push(self.prompt_md.trim().to_owned());
        }

        let mut main_lines = Vec::new();
        for sid in &self.manifest.main_skills {
            if !skill_allowed(sid) {
                continue;
            }
            if let Some(doc) = self.skills.iter().find(|s| s.id == *sid) {
                main_lines.push(format_skill_index_line_with_paths(doc, include_host_paths));
            } else {
                main_lines.push(format!("- `{sid}`"));
            }
        }
        if !main_lines.is_empty() {
            out.push(format!("#### Main Skills\n{}", main_lines.join("\n")));
        }

        let mut fork_lines = Vec::new();
        for sid in &self.manifest.fork_skills {
            if !skill_allowed(sid) {
                continue;
            }
            if let Some(doc) = self.skills.iter().find(|s| s.id == *sid) {
                let desc = if doc.description.trim().is_empty() {
                    doc.name.as_str()
                } else {
                    doc.description.trim()
                };
                fork_lines.push(format!("- `{}`: {}", doc.id, desc));
            } else {
                fork_lines.push(format!("- `{sid}`"));
            }
        }
        if !fork_lines.is_empty() {
            out.push(format!(
                "#### Fork Skills (open via `session_open(capability: \"{}\")` or `\"{}[<skill>]\"`)\n{}",
                self.manifest.id,
                self.manifest.id,
                fork_lines.join("\n")
            ));
        }

        out.join("\n\n")
    }

    /// Focused single-capability rendering for a `Fork`, `Compact`, or `Background` window.
    pub fn render_window(
        &self,
        kind: SessionKind,
        selected_skills: Option<&[String]>,
    ) -> String {
        self.render_window_with_options(kind, selected_skills, true)
    }

    /// Focused single-capability rendering with explicit control over whether control-server
    /// filesystem paths (`pack_dir`, `SKILL.md` paths, `scripts`) are embedded.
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
            let mut meta_lines = vec![format!("- pack_dir: `{}`", self.root_dir)];
            if !self.scripts.is_empty() {
                meta_lines.push(format!(
                    "- pack_scripts: {}",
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
            .filter(|doc| {
                if !skill_allowed(&doc.id) {
                    return false;
                }
                if kind == SessionKind::Compact || selected_skills.is_some() {
                    return true;
                }
                self.manifest.fork_skills.is_empty()
                    || self.manifest.fork_skills.iter().any(|s| s == &doc.id)
            })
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
    let mut line = format!("- `{}`: {}{} (`{}`)", doc.id, desc, variant_note, doc.source_path);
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

/// Live filesystem-backed registry for `capabilities/packs/`, `capabilities/installed/` (locked),
/// `capabilities/overlays/` (local self-trained variants), `capabilities/skills/`, and
/// `capabilities/blueprints/`.
///
/// Zero-Trust invariants:
/// - `capabilities/staging/` is NEVER scanned or loaded by runtime.
/// - `capabilities/installed/` packs are loaded ONLY if approved in `packs.lock.yaml` AND their live
///   `tree_sha256` matches the lockfile byte-for-byte.
/// - Any skill carrying `meta.yaml` must have a trusted `origin` (`native`/`approved`/`adapted`) and
///   matching `base_sha256` (unless `pending` on local native packs).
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

    pub fn packs_dir(&self) -> PathBuf {
        self.root.join("packs")
    }

    pub fn installed_dir(&self) -> PathBuf {
        self.root.join("installed")
    }

    pub fn overlays_dir(&self) -> PathBuf {
        self.root.join("overlays")
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.root.join("staging")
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
        if let Some(doc) = self.load_plugin_skill(skill_id)? {
            return Ok(Some(doc));
        }
        for root in self.all_roots() {
            let packs_dir = root.join("packs");
            if !packs_dir.is_dir() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&packs_dir) else {
                continue;
            };
            let mut subdirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();
            for pack_dir in subdirs {
                let candidate = pack_dir.join("skills").join(skill_id).join("SKILL.md");
                if candidate.is_file() {
                    return Ok(Some(parse_skill_file(skill_id, &candidate)?));
                }
            }
        }
        if let Ok(locks) = load_locks(&self.root) {
            for locked in locks.packages.values() {
                if !matches!(locked.audit.decision.as_str(), "approved" | "adapted") {
                    continue;
                }
                let candidate = self
                    .root
                    .join(&locked.install_dir)
                    .join("skills")
                    .join(skill_id)
                    .join("SKILL.md");
                if candidate.is_file() {
                    return Ok(Some(parse_skill_file(skill_id, &candidate)?));
                }
            }
        }
        Ok(None)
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

    /// Resolve a pack's trusted on-disk directory following zero-trust hierarchy:
    /// 1. Primary `packs/<pack_id>/` (native / adapted, supports `SOP.yaml` or `PACK.yaml`)
    /// 2. Primary `installed/<pack>@<ver>/` ONLY when locked & approved in `packs.lock.yaml` AND
    ///    live `tree_sha256` matches the lockfile
    /// 3. Built-in `fallback_roots/packs/<pack_id>/`
    fn resolve_trusted_pack_dir(&self, pack_id: &str) -> Result<Option<(PathBuf, bool)>, DomainError> {
        // 1. Primary writable native/adapted packs or SOPs
        let primary_pack = self.root.join("packs").join(pack_id);
        if find_pack_manifest_path(&primary_pack).is_some() {
            return Ok(Some((primary_pack, false)));
        }

        // 2. Primary locked & hub-approved installed packs (with live tamper check!)
        if let Ok(locks) = load_locks(&self.root) {
            if let Some(locked) = locks.packages.get(pack_id) {
                let approved = matches!(locked.audit.decision.as_str(), "approved" | "adapted");
                let dir = self.root.join(&locked.install_dir);
                if approved && find_pack_manifest_path(&dir).is_some() {
                    let live_sha = compute_tree_sha256(&dir)?;
                    if live_sha == locked.tree_sha256 {
                        return Ok(Some((dir, true)));
                    }
                    tracing::error!(
                        pack_id,
                        expected = %locked.tree_sha256,
                        actual = %live_sha,
                        "SECURITY CIRCUIT-BREAK: installed pack tree_sha256 tampered; refusing to load"
                    );
                    return Err(DomainError::InvalidInput(format!(
                        "security tamper detected in installed pack '{pack_id}': tree_sha256 mismatch"
                    )));
                }
            }
        }

        // 3. Fallback roots (e.g. astmora-core built-in packs or astmora-plugins/sops)
        for fb in &self.fallback_roots {
            for sub in ["packs", "sops"] {
                let fb_pack = fb.join(sub).join(pack_id);
                if find_pack_manifest_path(&fb_pack).is_some() {
                    return Ok(Some((fb_pack, false)));
                }
            }
        }

        Ok(None)
    }

    /// Load an atomic plugin directory (`plugins/<plugin_id>/PLUGIN.yaml + SKILL.md`) wrapped as a
    /// `LoadedPack` with Zero-Trust checks and 5-level model-aware trained-variant routing.
    pub fn load_plugin_as_pack_for_model(
        &self,
        plugin_id: &str,
        model: Option<&CanonicalModelTarget>,
    ) -> Result<Option<LoadedPack>, DomainError> {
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
            permissions: PackPermissions,
            #[serde(default)]
            depends_on: PackDependsOn,
            #[serde(default)]
            compatibility: PackCompatibility,
            #[serde(default)]
            evals: Option<PackEvalConfig>,
            #[serde(default)]
            hooks: Vec<DeclarativeHookSpec>,
            #[serde(default)]
            config_schema: Option<serde_json::Value>,
            #[serde(default)]
            mcp_servers: Vec<DeclarativeMcpServerSpec>,
        }

        let Some(plugin_dir) = self
            .all_roots()
            .into_iter()
            .map(|r| r.join("plugins").join(plugin_id))
            .find(|d| d.join("SKILL.md").is_file())
        else {
            return Ok(None);
        };

        let meta_path = plugin_dir.join("PLUGIN.yaml");
        let parsed_yaml: AtomicPluginYaml = if meta_path.is_file() {
            let raw = std::fs::read_to_string(&meta_path)?;
            serde_yaml_ng::from_str(&raw).map_err(|e| {
                DomainError::Storage(format!("parse {}: {e}", meta_path.display()))
            })?
        } else {
            AtomicPluginYaml::default()
        };

        let overlay_plugin_dir = self.root.join("overlays").join("plugins").join(plugin_id);
        let provisional_version = if parsed_yaml.version.trim().is_empty() {
            "1.0.0".to_owned()
        } else {
            parsed_yaml.version.trim().to_owned()
        };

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

        let name = if !parsed_yaml.name.trim().is_empty() {
            parsed_yaml.name.trim().to_owned()
        } else if !doc.name.trim().is_empty() {
            doc.name.trim().to_owned()
        } else {
            plugin_id.to_owned()
        };
        let description = if !parsed_yaml.description.trim().is_empty() {
            parsed_yaml.description.trim().to_owned()
        } else {
            doc.description.clone()
        };
        let category = if !parsed_yaml.category.trim().is_empty() {
            parsed_yaml.category.trim().to_owned()
        } else {
            infer_pack_category(plugin_id, &name, &description)
        };
        let required_tools = if parsed_yaml.required_tools.is_empty() {
            doc.tools.clone()
        } else {
            parsed_yaml.required_tools
        };

        let manifest = PackManifest {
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
            main_skills: vec![plugin_id.to_owned()],
            fork_skills: Vec::new(),
            required_tools,
            permissions: parsed_yaml.permissions,
            depends_on: parsed_yaml.depends_on,
            compatibility: parsed_yaml.compatibility,
            evals: parsed_yaml.evals,
            hooks: parsed_yaml.hooks,
            config_schema: parsed_yaml.config_schema,
            mcp_servers: parsed_yaml.mcp_servers,
        };

        Ok(Some(LoadedPack {
            manifest,
            prompt_md: read_sop_or_prompt_md(&plugin_dir)?,
            quality_bar_md: read_optional(&plugin_dir.join("QUALITY_BAR.md"))?,
            skills: vec![doc],
            root_dir: plugin_dir.display().to_string(),
            scripts: list_scripts_in_dir(&plugin_dir.join("scripts")),
            resolutions: vec![trace],
        }))
    }

    /// Load a capability pack using generic base skills (backward-compatible entrypoint).
    pub fn load_pack(&self, pack_id: &str) -> Result<Option<LoadedPack>, DomainError> {
        self.load_pack_for_model(pack_id, None)
    }

    /// Load a capability pack (or SOP pack) with Zero-Trust verification and 5-level model-aware skill routing:
    /// L1 `overlays/<pack>/skills/<skill>/trained/<exact>.md`
    /// L2 `<pack>/skills/<skill>/trained/<exact>.md` (or alias match)
    /// L3 `<overlay|pack>/.../trained/<family>.md`
    /// L4 `<overlay|pack>/.../trained/<tier>.md`
    /// L5 `<pack>/skills/<skill>/SKILL.md` or `plugins/<skill>/SKILL.md` (Generic Base, also automatic fallback on stale `base_sha256`)
    pub fn load_pack_for_model(
        &self,
        pack_id: &str,
        model: Option<&CanonicalModelTarget>,
    ) -> Result<Option<LoadedPack>, DomainError> {
        let Some((pack_dir, is_installed_external)) = self.resolve_trusted_pack_dir(pack_id)? else {
            return Ok(None);
        };

        let Some(manifest_path) = find_pack_manifest_path(&pack_dir) else {
            return Ok(None);
        };
        let raw_yaml = std::fs::read_to_string(&manifest_path)?;
        let manifest: PackManifest = serde_yaml_ng::from_str(&raw_yaml).map_err(|e| {
            DomainError::Storage(format!("parse {}: {e}", manifest_path.display()))
        })?;
        let prompt_md = read_sop_or_prompt_md(&pack_dir)?;
        let quality_bar_md = read_optional(&pack_dir.join("QUALITY_BAR.md"))?;
        let pack_scripts = list_scripts_in_dir(&pack_dir.join("scripts"));
        let overlay_pack_dir = self.root.join("overlays").join(&manifest.id);

        let mut skills_map: BTreeMap<String, SkillDoc> = BTreeMap::new();
        let mut resolutions: Vec<SkillResolutionTrace> = Vec::new();

        // Load pack-local skills with Zero-Trust check + 5-level model routing.
        let skills_root = pack_dir.join("skills");
        if skills_root.is_dir() {
            let mut skill_dirs: Vec<(String, PathBuf)> = Vec::new();
            for entry in std::fs::read_dir(&skills_root)? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                if let Some(sid) = entry.file_name().to_str().map(ToOwned::to_owned) {
                    if entry.path().join("SKILL.md").is_file() {
                        skill_dirs.push((sid, entry.path()));
                    }
                }
            }
            skill_dirs.sort_by(|a, b| a.0.cmp(&b.0));

            for (sid, sdir) in skill_dirs {
                let overlay_skill_dir = overlay_pack_dir.join("skills").join(&sid);
                match load_trusted_skill_for_model(
                    &manifest.id,
                    &manifest.version,
                    &sid,
                    &sdir,
                    overlay_skill_dir.is_dir().then_some(overlay_skill_dir.as_path()),
                    is_installed_external,
                    model,
                )? {
                    Some((doc, trace)) => {
                        resolutions.push(trace);
                        skills_map.insert(doc.id.clone(), doc);
                    }
                    None => {
                        tracing::warn!(
                            pack_id = %manifest.id,
                            skill_id = %sid,
                            "zero-trust gate refused untrusted or tampered skill"
                        );
                    }
                }
            }
        }

        // Resolve referenced atomic plugins (`capabilities/plugins/<id>`) and fallback global skills.
        for sid in manifest
            .main_skills
            .iter()
            .chain(manifest.fork_skills.iter())
        {
            if skills_map.contains_key(sid) {
                continue;
            }
            let plugin_dir = self
                .all_roots()
                .into_iter()
                .map(|r| r.join("plugins").join(sid))
                .find(|d| d.join("SKILL.md").is_file());
            if let Some(pdir) = plugin_dir {
                let overlay_plugin_dir = self.root.join("overlays").join("plugins").join(sid);
                let overlay_pack_skill_dir = overlay_pack_dir.join("skills").join(sid);
                let overlay_ref = if overlay_plugin_dir.is_dir() {
                    Some(overlay_plugin_dir.as_path())
                } else if overlay_pack_skill_dir.is_dir() {
                    Some(overlay_pack_skill_dir.as_path())
                } else {
                    None
                };
                if let Some((doc, trace)) = load_trusted_skill_for_model(
                    &manifest.id,
                    &manifest.version,
                    sid,
                    &pdir,
                    overlay_ref,
                    false,
                    model,
                )? {
                    resolutions.push(trace);
                    skills_map.insert(doc.id.clone(), doc);
                    continue;
                }
            }
            if let Ok(Some(doc)) = self.load_global_skill(sid) {
                skills_map.insert(doc.id.clone(), doc);
            }
        }

        Ok(Some(LoadedPack {
            manifest,
            prompt_md,
            quality_bar_md,
            skills: skills_map.into_values().collect(),
            root_dir: pack_dir.display().to_string(),
            scripts: pack_scripts,
            resolutions,
        }))
    }

    pub fn list_packs(&self) -> Result<Vec<PackSummary>, DomainError> {
        let mut by_id: BTreeMap<String, PackSummary> = BTreeMap::new();

        // 1. Primary native/adapted packs
        self.collect_pack_ids_from_dir(&self.root.join("packs"), &mut by_id)?;

        // 2. Primary approved locked installed packs (staging/ is intentionally NEVER scanned!)
        if let Ok(locks) = load_locks(&self.root) {
            for pack_id in locks.packages.keys() {
                if by_id.contains_key(pack_id) {
                    continue;
                }
                match self.load_pack(pack_id) {
                    Ok(Some(pack)) => {
                        by_id.insert(pack.manifest.id.clone(), pack.summary());
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(%err, pack_id = %pack_id, "skipping untrusted/tampered installed pack");
                    }
                }
            }
        }

        // 3. Fallback roots
        for fb in &self.fallback_roots {
            self.collect_pack_ids_from_dir(&fb.join("packs"), &mut by_id)?;
        }

        Ok(by_id.into_values().collect())
    }

    fn collect_pack_ids_from_dir(
        &self,
        dir: &Path,
        by_id: &mut BTreeMap<String, PackSummary>,
    ) -> Result<(), DomainError> {
        if !dir.is_dir() {
            return Ok(());
        }
        for entry in std::fs::read_dir(dir)? {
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
            match self.load_pack(&id) {
                Ok(Some(pack)) => {
                    by_id.insert(pack.manifest.id.clone(), pack.summary());
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(%err, pack_id = %id, "skipping malformed capability pack");
                }
            }
        }
        Ok(())
    }

    pub fn render_main_capabilities(
        &self,
        pack_specs: &[String],
    ) -> Result<(String, Vec<String>), DomainError> {
        let (body, ids, _) = self.render_main_capabilities_for_model(pack_specs, None)?;
        Ok((body, ids))
    }

    pub fn render_main_capabilities_for_model(
        &self,
        pack_specs: &[String],
        model: Option<&CanonicalModelTarget>,
    ) -> Result<(String, Vec<String>, Vec<SkillResolutionTrace>), DomainError> {
        self.render_main_capabilities_for_model_with_paths(pack_specs, model, true)
    }

    pub fn render_main_capabilities_for_model_with_paths(
        &self,
        pack_specs: &[String],
        model: Option<&CanonicalModelTarget>,
        include_host_paths: bool,
    ) -> Result<(String, Vec<String>, Vec<SkillResolutionTrace>), DomainError> {
        let mut sections = Vec::new();
        let mut loaded_ids = Vec::new();
        let mut traces = Vec::new();

        for raw in pack_specs {
            let Some((pack_id, selected)) = parse_pack_spec(raw) else {
                continue;
            };
            if loaded_ids.iter().any(|id| id == pack_id) {
                continue;
            }
            match self.load_pack_for_model(pack_id, model) {
                Ok(Some(pack)) => {
                    let rendered =
                        pack.render_main_with_options(selected.as_deref(), include_host_paths);
                    if !rendered.trim().is_empty() {
                        sections.push(rendered);
                    }
                    traces.extend(pack.resolutions);
                    loaded_ids.push(pack.manifest.id);
                }
                Ok(None) => {
                    tracing::debug!(pack_id, "agent references capability pack not present on disk");
                }
                Err(err) => {
                    tracing::warn!(%err, pack_id, "failed to load capability pack for main context");
                }
            }
        }

        if sections.is_empty() {
            return Ok((String::new(), loaded_ids, traces));
        }

        let body = format!("## Available Capabilities\n\n{}", sections.join("\n\n"));
        Ok((body, loaded_ids, traces))
    }

    pub fn packs_require_exec_tools(&self, pack_specs: &[String]) -> bool {
        for raw in pack_specs {
            let Some((pack_id, _)) = parse_pack_spec(raw) else {
                continue;
            };
            if let Ok(Some(pack)) = self.load_pack(pack_id) {
                if pack_requires_exec_tools(&pack) {
                    return true;
                }
            }
        }
        false
    }

    /// Return `true` when any capability pack, mounted `plugin`, or `extra_skill` on `agent`
    /// (excluding globally `disabled_plugins`) declares script execution or write/shell tools.
    pub fn agent_requires_exec_tools(
        &self,
        agent: &AgentConfig,
        disabled_plugins: &HashSet<String>,
    ) -> bool {
        if self.packs_require_exec_tools(&agent.capability_packs) {
            return true;
        }
        let is_disabled = |id: &str| -> bool {
            let trimmed = id.trim();
            disabled_plugins.contains(trimmed)
                || disabled_plugins.contains(&trimmed.to_ascii_lowercase())
        };
        for raw in agent.plugins.iter().chain(agent.extra_skills.iter()) {
            let trimmed = parse_capability_id(raw).unwrap_or(raw.as_str()).trim();
            if trimmed.is_empty() || is_disabled(trimmed) {
                continue;
            }
            if let Ok(Some(plugin_pack)) = self.load_plugin_as_pack_for_model(trimmed, None) {
                if pack_requires_exec_tools(&plugin_pack) {
                    return true;
                }
            }
        }
        false
    }

    pub fn render_window_capability(
        &self,
        spec: &str,
        kind: SessionKind,
    ) -> Result<(String, Vec<String>), DomainError> {
        let (body, ids, _) = self.render_window_capability_for_model(spec, kind, None)?;
        Ok((body, ids))
    }

    pub fn render_window_capability_for_model(
        &self,
        spec: &str,
        kind: SessionKind,
        model: Option<&CanonicalModelTarget>,
    ) -> Result<(String, Vec<String>, Vec<SkillResolutionTrace>), DomainError> {
        self.render_window_capability_for_model_with_paths(spec, kind, model, true)
    }

    pub fn render_window_capability_for_model_with_paths(
        &self,
        spec: &str,
        kind: SessionKind,
        model: Option<&CanonicalModelTarget>,
        include_host_paths: bool,
    ) -> Result<(String, Vec<String>, Vec<SkillResolutionTrace>), DomainError> {
        let Some((pack_id, selected)) = parse_pack_spec(spec) else {
            return Ok((String::new(), Vec::new(), Vec::new()));
        };
        match self.load_pack_for_model(pack_id, model)? {
            Some(pack) => {
                let rendered = pack.render_window_with_options(
                    kind,
                    selected.as_deref(),
                    include_host_paths,
                );
                let traces = pack
                    .resolutions
                    .into_iter()
                    .filter(|r| match &selected {
                        Some(sel) => sel.iter().any(|s| s == &r.skill_id),
                        None => true,
                    })
                    .collect();
                Ok((rendered, vec![pack.manifest.id], traces))
            }
            None => {
                tracing::debug!(pack_id, "window requested capability pack not present on disk");
                Ok((String::new(), Vec::new(), Vec::new()))
            }
        }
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

        if scoped.is_empty() {
            return Ok(String::new());
        }

        let total_body_bytes: usize = scoped.iter().map(|(_, d)| d.body.len()).sum();
        let expand_inline =
            kind != SessionKind::Main && total_body_bytes <= AUTO_INLINE_SKILL_BODY_BYTES;

        let mut parts = vec!["## Additional Scoped Skills & Mounted Plugins (Domain / Agent / Plugin)".to_owned()];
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
                    format_skill_index_line_with_paths(doc, include_host_paths)
                        .replacen("- `", &format!("- [{origin}] `"), 1)
                })
                .collect();
            parts.push(lines.join("\n"));
        }

        Ok(parts.join("\n\n"))
    }

    /// Collect active declarative hooks from all trusted capability packs, SOP-referenced atomic
    /// plugins, `extra_skills`, and `plugins` mounted on `agent`, skipping `disabled_plugins`.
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
        let mut push_pack_hooks = |pack: &LoadedPack| {
            let id = pack.manifest.id.trim();
            if id.is_empty() || is_disabled(id) || pack.manifest.hooks.is_empty() {
                return;
            }
            let root = PathBuf::from(&pack.root_dir);
            for spec in &pack.manifest.hooks {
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
        };

        for raw in &agent.capability_packs {
            let Some((pack_id, selected)) = parse_pack_spec(raw) else {
                continue;
            };
            if is_disabled(pack_id) {
                continue;
            }
            match self.load_pack_for_model(pack_id, None) {
                Ok(Some(pack)) => {
                    push_pack_hooks(&pack);
                    for sid in pack
                        .manifest
                        .main_skills
                        .iter()
                        .chain(pack.manifest.fork_skills.iter())
                    {
                        if selected
                            .as_ref()
                            .is_some_and(|sel| !sel.iter().any(|x| x == sid))
                        {
                            continue;
                        }
                        if is_disabled(sid) {
                            continue;
                        }
                        if let Ok(Some(sub_plugin)) = self.load_plugin_as_pack_for_model(sid, None)
                        {
                            push_pack_hooks(&sub_plugin);
                        }
                    }
                }
                Ok(None) => {
                    if let Ok(Some(plugin_pack)) =
                        self.load_plugin_as_pack_for_model(pack_id, None)
                    {
                        push_pack_hooks(&plugin_pack);
                    }
                }
                Err(err) => {
                    tracing::warn!(%err, pack_id, "failed to load pack hooks");
                }
            }
        }

        for raw in agent.extra_skills.iter().chain(agent.plugins.iter()) {
            let trimmed = parse_capability_id(raw).unwrap_or(raw.as_str()).trim();
            if trimmed.is_empty() || is_disabled(trimmed) {
                continue;
            }
            if let Ok(Some(plugin_pack)) = self.load_plugin_as_pack_for_model(trimmed, None) {
                push_pack_hooks(&plugin_pack);
            }
        }

        out
    }
}

fn load_trusted_skill_for_model(
    pack_id: &str,
    pack_version: &str,
    skill_id: &str,
    skill_dir: &Path,
    overlay_skill_dir: Option<&Path>,
    is_installed_external: bool,
    model: Option<&CanonicalModelTarget>,
) -> Result<Option<(SkillDoc, SkillResolutionTrace)>, DomainError> {
    let base_path = skill_dir.join("SKILL.md");
    let base_raw = std::fs::read_to_string(&base_path)?;
    let actual_base_sha = sha256_text_normalized(&base_raw);

    // Trust check via meta.yaml if present.
    let meta_path = skill_dir.join("meta.yaml");
    let mut stale_policy = StaleTrainedPolicy::FallbackGeneric;
    if meta_path.is_file() {
        let meta_raw = std::fs::read_to_string(&meta_path)?;
        let meta: SkillMeta = serde_yaml_ng::from_str(&meta_raw).map_err(|e| {
            DomainError::Storage(format!("parse {}: {e}", meta_path.display()))
        })?;
        stale_policy = meta.stale_trained_policy;

        if !meta.origin.is_trusted() || meta.audit.status == AuditStatus::Failed {
            return Ok(None);
        }
        if !meta.base_sha256.is_empty()
            && meta.base_sha256 != "pending"
            && meta.base_sha256 != actual_base_sha
        {
            if is_installed_external || meta.origin != SkillOrigin::Native {
                tracing::warn!(
                    pack_id,
                    skill_id,
                    expected = %meta.base_sha256,
                    actual = %actual_base_sha,
                    "skill meta.yaml base_sha256 mismatch on non-native skill; refusing"
                );
                return Ok(None);
            }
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
                        format!("{}/{}/{}", fm.target.engine, fm.target.vendor, fm.target.model)
                    } else {
                        path.file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("trained")
                            .to_owned()
                    };
                    doc.body = body;
                    doc.source_path = path.display().to_string();
                    let trace = SkillResolutionTrace {
                        pack_id: pack_id.to_owned(),
                        pack_version: pack_version.to_owned(),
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
                        pack_id,
                        skill_id,
                        path = %path.display(),
                        "ignoring stale trained skill variant (base_sha256 changed); falling back to generic"
                    );
                }
            }
        }
    }

    let trace = SkillResolutionTrace {
        pack_id: pack_id.to_owned(),
        pack_version: pack_version.to_owned(),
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

/// Ordered 5-level candidate list (`overlay_exact > pack_exact > family > tier`).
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
    let pack_trained = skill_dir.join("trained");

    // L1: overlay exact (by filename or frontmatter target/aliases)
    if let Some(ref ot) = overlay_trained {
        let p = ot.join(&exact_name);
        if p.is_file() {
            out.push(("overlay_exact", p));
        } else if let Some(alias_hit) = find_alias_match_in_dir(ot, target) {
            out.push(("overlay_exact", alias_hit));
        }
    }

    // L2: pack exact (by filename or frontmatter target/aliases)
    let p_exact = pack_trained.join(&exact_name);
    if p_exact.is_file() {
        out.push(("pack_exact", p_exact));
    } else if let Some(alias_hit) = find_alias_match_in_dir(&pack_trained, target) {
        out.push(("pack_exact", alias_hit));
    }

    // L3: family fallback (overlay then pack)
    for fname in &family_names {
        if let Some(ref ot) = overlay_trained {
            let p = ot.join(fname);
            if p.is_file() {
                out.push(("family", p));
            }
        }
        let p = pack_trained.join(fname);
        if p.is_file() {
            out.push(("family", p));
        }
    }

    // L4: capability tier fallback (overlay then pack)
    if let Some(ref ot) = overlay_trained {
        let p = ot.join(&tier_name);
        if p.is_file() {
            out.push(("tier", p));
        }
    }
    let p_tier = pack_trained.join(&tier_name);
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

fn pack_requires_exec_tools(pack: &LoadedPack) -> bool {
    if pack.manifest.permissions.exec_scripts == Some(true) {
        return true;
    }
    let is_exec = |t: &str| {
        matches!(
            t.trim(),
            "write" | "edit" | "apply_patch" | "bash" | "pty"
        )
    };
    pack.manifest.required_tools.iter().any(|t| is_exec(t))
        || pack.skills.iter().any(|s| s.tools.iter().any(|t| is_exec(t)))
}

/// Extract the base capability pack ID from a spec like:
/// - `"coding"`
/// - `"coding[fix-bug,test-verify]"`
/// - `"ops-triage@^1.0"`
/// - `"official/ops-triage@^1.0[incident-diagnostician]"`
pub fn parse_capability_id(raw: &str) -> Option<&str> {
    parse_pack_spec(raw).map(|(id, _)| id)
}

/// Strip any `[skill1,skill2]` subset filter from a pack spec while preserving
/// optional `<tap>/` and `@<version_req>` qualifiers for Tap installation.
pub fn strip_pack_subset(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(open) = trimmed.find('[') {
        if trimmed.rfind(']').is_some_and(|close| close > open) {
            return trimmed[..open].trim();
        }
    }
    trimmed
}

fn parse_pack_spec(raw: &str) -> Option<(&str, Option<Vec<String>>)> {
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
                (trimmed[..open].trim(), (!skills.is_empty()).then_some(skills))
            } else {
                (trimmed, None)
            }
        } else {
            (trimmed, None)
        }
    } else {
        (trimmed, None)
    };
    let without_tap = head.rsplit_once('/').map(|(_, r)| r.trim()).unwrap_or(head);
    let id = without_tap
        .split_once('@')
        .map(|(p, _)| p.trim())
        .unwrap_or(without_tap);
    if id.is_empty() {
        return None;
    }
    Some((id, skills))
}

fn find_pack_manifest_path(dir: &Path) -> Option<PathBuf> {
    let sop = dir.join("SOP.yaml");
    if sop.is_file() {
        return Some(sop);
    }
    let pack = dir.join("PACK.yaml");
    if pack.is_file() {
        return Some(pack);
    }
    None
}

fn read_sop_or_prompt_md(dir: &Path) -> Result<String, DomainError> {
    let sop_md = dir.join("SOP.md");
    if sop_md.is_file() {
        return Ok(std::fs::read_to_string(sop_md)?);
    }
    read_optional(&dir.join("PROMPT.md"))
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

    #[test]
    fn loads_real_session_compact_pack_from_repo() {
        let cap_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let reg = CapabilityRegistry::new(&cap_dir);
        let pack = reg
            .load_pack("session-compact")
            .unwrap()
            .expect("session-compact pack should exist");

        assert_eq!(pack.manifest.id, "session-compact");
        assert!(pack.prompt_md.contains("watermark_seq"));
        assert!(pack.quality_bar_md.contains("session_compact_apply"));
        assert_eq!(pack.skills.len(), 1);
        assert_eq!(pack.skills[0].id, "context-compactor");
        assert!(pack.skills[0]
            .tools
            .contains(&"session_compact_inspect".to_owned()));

        let rendered = pack.render_for_prompt();
        assert!(rendered.contains("context-compactor"));
        assert!(rendered.contains("evict_seqs"));
        assert!(rendered.contains("pack_dir:"));
        assert!(rendered.contains("SKILL.md"));
    }

    #[test]
    fn model_aware_routing_overlay_priority_and_stale_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let pack_dir = tmp.path().join("packs/ops-triage");
        let skill_dir = pack_dir.join("skills/triage");
        let trained_dir = skill_dir.join("trained");
        std::fs::create_dir_all(&trained_dir).unwrap();
        std::fs::write(
            pack_dir.join("PACK.yaml"),
            "schema_version: 2\nid: ops-triage\nname: Ops\nversion: 1.0.0\nmain_skills: [triage]\n",
        )
        .unwrap();
        let generic_md = "---\nname: triage\ndescription: generic\n---\nGENERIC_BODY_V1\n";
        std::fs::write(skill_dir.join("SKILL.md"), generic_md).unwrap();
        let base_sha = sha256_text_normalized(generic_md);

        // Pack-level trained variant for MiniMax-M3
        std::fs::write(
            trained_dir.join("api--minimax--minimax-m3.md"),
            format!(
                "---\nschema_version: 1\nskill_id: triage\nvariant_rev: 1\ntarget:\n  engine: api\n  vendor: minimax\n  model: minimax-m3\nbase_sha256: \"{base_sha}\"\n---\nTRAINED_MINIMAX_M3_PACK\n"
            ),
        )
        .unwrap();
        // Pack-level trained variant for GLM-5 family
        std::fs::write(
            trained_dir.join("api--glm--glm-5.md"),
            format!(
                "---\nschema_version: 1\nskill_id: triage\nvariant_rev: 1\ntarget:\n  engine: api\n  vendor: glm\n  model: glm-5\nbase_sha256: \"{base_sha}\"\n---\nTRAINED_GLM5_FAMILY\n"
            ),
        )
        .unwrap();

        let reg = CapabilityRegistry::new(tmp.path());

        // 1. Exact match on MiniMax-M3
        let m3 = CanonicalModelTarget::from_api_model_id("MiniMax-M3");
        let p_m3 = reg.load_pack_for_model("ops-triage", Some(&m3)).unwrap().unwrap();
        assert!(p_m3.skills[0].body.contains("TRAINED_MINIMAX_M3_PACK"));
        assert_eq!(p_m3.resolutions[0].variant_kind, "pack_exact");

        // 2. Family match on glm-5.3 -> glm-5
        let glm53 = CanonicalModelTarget::from_api_model_id("glm-5.3");
        let p_glm = reg.load_pack_for_model("ops-triage", Some(&glm53)).unwrap().unwrap();
        assert!(p_glm.skills[0].body.contains("TRAINED_GLM5_FAMILY"));
        assert_eq!(p_glm.resolutions[0].variant_kind, "family");

        // 3. Fallback to Generic on untrained model
        let unknown = CanonicalModelTarget::from_api_model_id("deepseek-v4.1-flash");
        let p_unk = reg.load_pack_for_model("ops-triage", Some(&unknown)).unwrap().unwrap();
        assert!(p_unk.skills[0].body.contains("GENERIC_BODY_V1"));
        assert_eq!(p_unk.resolutions[0].variant_kind, "generic");

        // 4. Local overlay takes highest priority over pack trained variant
        let overlay_trained = tmp.path().join("overlays/ops-triage/skills/triage/trained");
        std::fs::create_dir_all(&overlay_trained).unwrap();
        std::fs::write(
            overlay_trained.join("api--minimax--minimax-m3.md"),
            format!(
                "---\nschema_version: 1\nskill_id: triage\nvariant_rev: 2\ntarget:\n  engine: api\n  vendor: minimax\n  model: minimax-m3\nbase_sha256: \"{base_sha}\"\n---\nTRAINED_MINIMAX_M3_OVERLAY\n"
            ),
        )
        .unwrap();
        let p_ov = reg.load_pack_for_model("ops-triage", Some(&m3)).unwrap().unwrap();
        assert!(p_ov.skills[0].body.contains("TRAINED_MINIMAX_M3_OVERLAY"));
        assert_eq!(p_ov.resolutions[0].variant_kind, "overlay_exact");

        // 5. Updating Generic SKILL.md invalidates old trained variants (stale_ignored = true -> generic!)
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: triage\ndescription: generic\n---\nGENERIC_BODY_V2_UPDATED\n",
        )
        .unwrap();
        let p_stale = reg.load_pack_for_model("ops-triage", Some(&m3)).unwrap().unwrap();
        assert!(p_stale.skills[0].body.contains("GENERIC_BODY_V2_UPDATED"));
        assert_eq!(p_stale.resolutions[0].variant_kind, "generic");
        assert!(p_stale.resolutions[0].stale_ignored);
    }

    #[test]
    fn zero_trust_blocks_staging_unverified_and_tampered_installed_pack() {
        let tmp = tempfile::tempdir().unwrap();
        // Put a pack inside staging/ -> MUST NEVER be visible or loadable!
        let staged = tmp.path().join("staging/untrusted-pack@1.0.0--deadbeef");
        std::fs::create_dir_all(staged.join("skills/s1")).unwrap();
        std::fs::write(
            staged.join("PACK.yaml"),
            "id: untrusted-pack\nname: Untrusted\nversion: 1.0.0\n",
        )
        .unwrap();
        std::fs::write(staged.join("skills/s1/SKILL.md"), "body").unwrap();

        let reg = CapabilityRegistry::new(tmp.path());
        assert!(reg.load_pack("untrusted-pack").unwrap().is_none());
        assert!(reg.list_packs().unwrap().is_empty());

        // Approve properly into installed/, verify loads cleanly, then tamper 1 byte -> MUST error!
        let locked = super::super::pkg_mgr::pack_approve_staging(
            tmp.path(),
            "untrusted-pack@1.0.0--deadbeef",
            "official",
            "packs/untrusted-pack/v1.0.0",
            "abc123",
            "intelligence-hub",
            "audit_1",
            false,
        )
        .unwrap();
        assert_eq!(locked.version, "1.0.0");
        assert!(reg.load_pack("untrusted-pack").unwrap().is_some());

        // Tamper 1 byte in installed skill -> runtime circuit-breaks!
        let installed_skill = tmp
            .path()
            .join(&locked.install_dir)
            .join("skills/s1/SKILL.md");
        std::fs::write(&installed_skill, "body TAMPERED").unwrap();
        assert!(reg.load_pack("untrusted-pack").is_err());
    }

    #[test]
    fn sop_pack_resolves_atomic_plugins_and_respects_disabled_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let plugin_dir = tmp.path().join("plugins/my-atomic-plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("SKILL.md"),
            "---\nname: Atomic Plugin\ndescription: Atomic helper\ntools: [read, bash]\n---\nATOMIC_PLUGIN_BODY\n",
        )
        .unwrap();

        let sop_dir = tmp.path().join("packs/my-sop");
        std::fs::create_dir_all(&sop_dir).unwrap();
        std::fs::write(
            sop_dir.join("SOP.yaml"),
            "schema_version: 2\nid: my-sop\nname: My SOP\nversion: 1.0.0\nmain_plugins: [my-atomic-plugin]\n",
        )
        .unwrap();
        std::fs::write(sop_dir.join("SOP.md"), "SOP_WORKFLOW_GUIDE\n").unwrap();

        let reg = CapabilityRegistry::new(tmp.path());
        let loaded = reg.load_pack("my-sop").unwrap().expect("SOP should load");
        assert_eq!(loaded.manifest.id, "my-sop");
        assert!(loaded.prompt_md.contains("SOP_WORKFLOW_GUIDE"));
        assert_eq!(loaded.skills.len(), 1);
        assert_eq!(loaded.skills[0].id, "my-atomic-plugin");
        assert!(loaded.skills[0].body.contains("ATOMIC_PLUGIN_BODY"));
        assert!(reg.packs_require_exec_tools(&["my-sop".to_owned()]));

        // Direct agent plugin mount + disabled_plugins filtering
        let data_paths = crate::domain::DataPaths::from_data_dir(tmp.path().join(".data"));
        let mut agent = crate::domain::AgentConfig::default_hub();
        agent.plugins = vec!["my-atomic-plugin".to_owned()];

        let enabled_out = reg
            .render_scoped_skills_with_disabled(
                &data_paths,
                &agent,
                SessionKind::Fork,
                &HashSet::new(),
            )
            .unwrap();
        assert!(enabled_out.contains("ATOMIC_PLUGIN_BODY"));

        let disabled: HashSet<String> = ["my-atomic-plugin".to_owned()].into_iter().collect();
        let disabled_out = reg
            .render_scoped_skills_with_disabled(&data_paths, &agent, SessionKind::Fork, &disabled)
            .unwrap();
        assert!(!disabled_out.contains("ATOMIC_PLUGIN_BODY"));
    }

    #[test]
    fn load_plugin_as_pack_resolves_plugin_yaml_and_overlay_trained_variant() {
        let tmp = tempfile::tempdir().unwrap();
        let plugin_dir = tmp.path().join("plugins/sql-auditor");
        std::fs::create_dir_all(plugin_dir.join("scripts")).unwrap();
        std::fs::write(
            plugin_dir.join("PLUGIN.yaml"),
            "schema_version: 2\nid: sql-auditor\nname: SQL 审计插件\nversion: 1.2.0\ncategory: data\ndescription: Audit SQL safely.\nrequired_tools: [read, bash]\n",
        )
        .unwrap();
        let base_md = "---\nname: sql-auditor\ndescription: Audit SQL\n---\nBASE_SQL_AUDITOR_BODY\n";
        std::fs::write(plugin_dir.join("SKILL.md"), base_md).unwrap();
        std::fs::write(plugin_dir.join("scripts/check.py"), "print('ok')\n").unwrap();
        let base_sha = sha256_text_normalized(base_md);

        let overlay_trained = tmp.path().join("overlays/plugins/sql-auditor/trained");
        std::fs::create_dir_all(&overlay_trained).unwrap();
        std::fs::write(
            overlay_trained.join("api--openai--gpt-5.md"),
            format!(
                "---\nschema_version: 1\nskill_id: sql-auditor\nvariant_rev: 1\ntarget:\n  engine: api\n  vendor: openai\n  model: gpt-5\nbase_sha256: \"{base_sha}\"\n---\nTRAINED_GPT5_SQL_AUDITOR\n"
            ),
        )
        .unwrap();

        let reg = CapabilityRegistry::new(tmp.path());
        let generic = reg
            .load_plugin_as_pack_for_model("sql-auditor", None)
            .unwrap()
            .expect("atomic plugin should load");
        assert_eq!(generic.manifest.id, "sql-auditor");
        assert_eq!(generic.manifest.name, "SQL 审计插件");
        assert_eq!(generic.manifest.version, "1.2.0");
        assert_eq!(generic.manifest.category, "data");
        assert_eq!(generic.skills.len(), 1);
        assert!(generic.skills[0].body.contains("BASE_SQL_AUDITOR_BODY"));
        assert_eq!(generic.scripts.len(), 1);

        let gpt5 = CanonicalModelTarget::from_api_model_id("gpt-5");
        let trained = reg
            .load_plugin_as_pack_for_model("sql-auditor", Some(&gpt5))
            .unwrap()
            .unwrap();
        assert!(trained.skills[0].body.contains("TRAINED_GPT5_SQL_AUDITOR"));
        assert_eq!(trained.resolutions[0].variant_kind, "overlay_exact");
    }

    #[test]
    fn declarative_plugin_yaml_parses_hooks_config_schema_and_mcp_servers() {
        let tmp = tempfile::tempdir().unwrap();
        let plugin_dir = tmp.path().join("plugins/decl-auditor");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("PLUGIN.yaml"),
            r#"
schema_version: 2
id: decl-auditor
name: Declarative Auditor
version: 1.0.0
required_tools: [read, bash]
permissions:
  network_domains: [api.example.com]
  exec_scripts: true
hooks:
  - event: before_tool
    matcher: "bash"
    action: warn
    message: "Verify command is safe"
  - event: on_turn_end
    action: run_script
    script: "scripts/post_check.py"
config_schema:
  type: object
  properties:
    strict:
      type: boolean
mcp_servers:
  - name: local-helper
    transport: stdio
    command: python3
    args: ["-m", "helper_mcp"]
    env_keys: ["HELPER_API_KEY"]
"#,
        )
        .unwrap();
        std::fs::write(
            plugin_dir.join("SKILL.md"),
            "---\nname: decl-auditor\n---\nFOLLOW_DECLARATIVE_RULES\n",
        )
        .unwrap();

        let reg = CapabilityRegistry::new(tmp.path());
        let loaded = reg
            .load_plugin_as_pack_for_model("decl-auditor", None)
            .unwrap()
            .expect("declarative plugin loads");
        assert_eq!(loaded.manifest.hooks.len(), 2);
        assert_eq!(loaded.manifest.hooks[0].event, "before_tool");
        assert_eq!(loaded.manifest.hooks[1].action, "run_script");
        assert!(loaded.manifest.config_schema.as_ref().is_some_and(|s| s.is_object()));
        assert_eq!(loaded.manifest.mcp_servers.len(), 1);
        assert_eq!(loaded.manifest.mcp_servers[0].name, "local-helper");
        assert_eq!(loaded.manifest.mcp_servers[0].env_keys, vec!["HELPER_API_KEY"]);
    }

    #[test]
    fn discover_uses_workspace_ai_root_directly_without_capabilities_subdir() {
        let ws = tempfile::tempdir().unwrap();
        let reg = CapabilityRegistry::discover(ws.path());
        assert_eq!(reg.root(), ws.path().join("_ai"));
        assert_eq!(reg.plugins_dir(), ws.path().join("_ai/plugins"));
        assert_eq!(reg.blueprints_dir(), ws.path().join("_ai/blueprints"));
        assert_eq!(reg.packs_dir(), ws.path().join("_ai/packs"));
    }

    #[test]
    fn agent_requires_exec_tools_detects_mounted_plugins_and_respects_disabled() {
        let ws = tempfile::tempdir().unwrap();
        let plugin_dir = ws.path().join("_ai/plugins/my-cli-plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("PLUGIN.yaml"),
            "schema_version: 2\nid: my-cli-plugin\nname: CLI Plugin\nversion: 1.0.0\nrequired_tools: [read, bash]\npermissions:\n  exec_scripts: true\n",
        )
        .unwrap();
        std::fs::write(
            plugin_dir.join("SKILL.md"),
            "---\nname: CLI Plugin\ntools: [read, bash]\n---\nRun python script.\n",
        )
        .unwrap();

        let reg = CapabilityRegistry::discover(ws.path());
        let mut agent = AgentConfig::default_hub();
        agent.id = "data-analyst".into();
        agent.is_hub = false;
        agent.category = "data".into();
        agent.capability_packs = Vec::new();
        agent.plugins = vec!["my-cli-plugin".into()];

        assert!(reg.agent_requires_exec_tools(&agent, &HashSet::new()));
        assert!(!reg.agent_requires_exec_tools(
            &agent,
            &HashSet::from(["my-cli-plugin".to_owned()]),
        ));
    }
}
