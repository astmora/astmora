pub mod blueprint;
pub mod embedded;
pub mod forge;
pub mod model_target;
pub mod registry;
pub mod sanitize;
pub mod search;
pub mod trust;

pub use blueprint::{
    blueprint_path, list_blueprints, load_blueprint, normalize_blueprint_permission_mode,
    save_blueprint, AgentBlueprint, BlueprintSummary,
};
pub use embedded::{
    default_embedded_capabilities_dir, materialize_embedded_capabilities,
    EMBEDDED_CORE_CAPABILITIES, EMBEDDED_CORE_CAPABILITIES_HASH,
};
pub use forge::{
    connect_mcp_server, list_mcp_servers, remove_mcp_server, write_plugin_ui, write_script,
    write_skill, McpServerSpec, McpTransport, WritePluginUiRequest, WriteScriptRequest,
    WriteSkillRequest, WrittenPluginUi,
};
pub use model_target::CanonicalModelTarget;
pub use registry::{
    infer_capability_category, parse_capability_id, parse_skill_file, parse_trained_skill_file,
    CapabilityRegistry, DeclarativeHookSpec, DeclarativeMcpServerSpec, EnvKeyDep, LoadedPlugin,
    PluginActionSpec, PluginBrainScope, PluginCommandContribution, PluginCompatibility,
    PluginComposerActionContribution, PluginContributes, PluginDependsOn, PluginEvalConfig,
    PluginManifest, PluginPermissions, PluginRuntimeSpec, PluginSlashCommandContribution,
    PluginStatusBarContribution, PluginSummary, PluginWorkbenchPanelContribution,
    ResolvedPluginHook, RuntimeBinDep, SamplingHints, SkillDoc, SkillResolutionTrace,
    TrainedEvalReport, TrainedSkillFrontmatter, TrainedTargetSpec, ALLOWED_PLUGIN_ACTION_TYPES,
    ALLOWED_PLUGIN_BRIDGE_SCOPES,
};
pub use sanitize::{
    sanitize_text_check, sanitize_text_for_eval, scrub_telemetry_text, SanitizeFinding,
};
pub use search::{
    CapabilitySearchHit, CapabilitySearchIndex, CapabilitySearchKind, CapabilitySearchReport,
    CapabilitySearchRequest,
};
pub use trust::{
    compute_tree_sha256, static_scan_blueprint_yaml, static_scan_pack, AuditStatus, RiskLevel,
    SkillAuditRecord, SkillDerivedFrom, SkillMeta, SkillOrigin, StaleTrainedPolicy,
    StaticScanFinding, StaticScanReport,
};
