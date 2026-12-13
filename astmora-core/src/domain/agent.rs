use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{
    error::DomainError,
    paths::{atomic_write_json, validate_id, DataPaths},
    session::SessionEngine,
};

pub const HUB_AGENT_ID: &str = "intelligence-hub";
pub const AUDIT_OFFICER_ID: &str = "audit-officer";
pub const GATE_OFFICER_ID: &str = "gate-officer";
pub const BUILD_OFFICER_ID: &str = "build-officer";
pub const GOVERNANCE_AGENT_IDS: [&str; 3] = [AUDIT_OFFICER_ID, GATE_OFFICER_ID, BUILD_OFFICER_ID];
pub const LOCAL_ACP_DEVICE_SENTINEL: &str = "local";

pub fn is_governance_agent_id(id: &str) -> bool {
    let clean = id.trim().to_ascii_lowercase();
    matches!(
        clean.as_str(),
        AUDIT_OFFICER_ID | GATE_OFFICER_ID | BUILD_OFFICER_ID
    )
}

pub fn is_protected_system_agent_id(id: &str) -> bool {
    let clean = id.trim().to_ascii_lowercase();
    clean == HUB_AGENT_ID
}

pub fn canonical_governance_agent_id(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        AUDIT_OFFICER_ID | "triad:reviewer" | "reviewer" | "a" => Some(AUDIT_OFFICER_ID),
        GATE_OFFICER_ID | "triad:guardian" | "guardian" | "b" => Some(GATE_OFFICER_ID),
        BUILD_OFFICER_ID | "triad:builder" | "builder" | "c" => Some(BUILD_OFFICER_ID),
        _ => None,
    }
}

/// Normalize an optional per-agent global nickname:
/// collapses whitespace/newlines to single spaces, returns `None` when empty,
/// and clamps to 32 Unicode scalar values.
pub fn normalize_agent_nickname(raw: Option<&str>) -> Option<String> {
    let normalized = raw?.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        None
    } else {
        Some(normalized.chars().take(32).collect())
    }
}

/// Normalize an optional per-agent soft-default working directory path (local or remote).
pub fn normalize_workspace_dir(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut normalized = trimmed.replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

/// Normalize an optional device binding ID (`None`, empty, `"local"`, or legacy `"server"` all map to `None` = local device).
pub fn normalize_device_id(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| {
            !s.is_empty() && !s.eq_ignore_ascii_case("local") && !s.eq_ignore_ascii_case("server")
        })
        .map(ToOwned::to_owned)
}

/// Normalize an explicit `acp_device` field value:
/// - `None` or empty => `None` (inherit the agent/session Hands device)
/// - `"local"` or `"server"` (case-insensitive) => `Some("local")` (explicit Center Host compute override)
/// - any peer ID => `Some(id)`
pub fn normalize_acp_device_field(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        None
    } else if trimmed.eq_ignore_ascii_case("local") || trimmed.eq_ignore_ascii_case("server") {
        Some(LOCAL_ACP_DEVICE_SENTINEL.to_owned())
    } else {
        Some(trimmed.to_owned())
    }
}

/// Resolve the effective Hands (workspace & tool execution) device (`None` = Center Host).
pub fn resolve_hands_device(
    agent_device: Option<&str>,
    session_target: Option<&str>,
) -> Option<String> {
    normalize_device_id(agent_device.or(session_target))
}

/// Resolve the effective Brain (ACP compute host) device (`None` = Center Host, `Some(id)` = remote peer).
pub fn resolve_acp_host_device(
    agent_device: Option<&str>,
    session_target: Option<&str>,
    session_acp_device: Option<&str>,
) -> Option<String> {
    if let Some(raw) = session_acp_device.map(str::trim).filter(|s| !s.is_empty()) {
        if raw.eq_ignore_ascii_case("local") || raw.eq_ignore_ascii_case("server") {
            return None;
        }
        return Some(raw.to_owned());
    }
    resolve_hands_device(agent_device, session_target)
}

/// Infer canonical domain category slug (`office` | `media` | `creative` | `data` |
/// `engineering` | `operations` | `life` | `meta` | `general`) for an agent or blueprint.
/// Checks primary identity (`id`) first, then primary mounted plugin (`plugins[0]`), and
/// only then falls back to all mounted plugins so secondary utility mounts never override
/// an engineering or SRE specialist's primary domain.
pub fn infer_agent_category(is_hub: bool, id: &str, plugins: &[String]) -> String {
    if is_hub {
        return "meta".to_owned();
    }
    let classify = |text: &str| -> Option<&'static str> {
        let s = text.to_ascii_lowercase();
        if s.contains("intelligence-hub")
            || s.contains("capability-scout")
            || s.contains("self-upgrade")
            || s.contains("session-compact")
        {
            Some("meta")
        } else if s.contains("ops")
            || s.contains("sre")
            || s.contains("devops")
            || s.contains("triage")
            || s.contains("responder")
        {
            Some("operations")
        } else if s.contains("office")
            || s.contains("pdf")
            || s.contains("excel")
            || s.contains("docx")
            || s.contains("pptx")
        {
            Some("office")
        } else if s.contains("media")
            || s.contains("video")
            || s.contains("audio")
            || s.contains("ffmpeg")
        {
            Some("media")
        } else if s.contains("frontend")
            || s.contains("software")
            || s.contains("coding")
            || s.contains("game")
            || s.contains("debug")
            || s.contains("code-review")
        {
            Some("engineering")
        } else if s.contains("visual")
            || s.contains("writing")
            || s.contains("writer")
            || s.contains("creative")
            || s.contains("design")
        {
            Some("creative")
        } else if s.contains("data") || s.contains("analytic") || s.contains("research") {
            Some("data")
        } else if s.contains("life")
            || s.contains("personal")
            || s.contains("device")
            || s.contains("phone")
            || s.contains("assistant")
        {
            Some("life")
        } else {
            None
        }
    };
    if let Some(cat) = classify(id) {
        return cat.to_owned();
    }
    if let Some(first_plugin) = plugins.first() {
        let base = first_plugin.split('[').next().unwrap_or(first_plugin);
        if let Some(cat) = classify(base) {
            return cat.to_owned();
        }
    }
    for plugin in plugins.iter().skip(1) {
        let base = plugin.split('[').next().unwrap_or(plugin);
        if let Some(cat) = classify(base) {
            return cat.to_owned();
        }
    }
    "engineering".to_owned()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerMode {
    /// Default: woken only by external events (user chat, collaboration) or explicit `schedule` timers.
    #[default]
    EventOnly,
    /// Host runs 0-Token condition probes / patrol checks and wakes the agent only when a condition hits.
    #[serde(alias = "patrol_probe")]
    ConditionProbe,
    /// Periodic proactive pulse cadence; wakes on a configured rhythm to check state and decide whether to reach out.
    #[serde(alias = "life_pulse")]
    ProactivePulse,
}

/// Sole declarative definition of an agent, stored atomically in `.data/agents/<id>/agent.json`.
/// Zero runtime state (sessions, messages, cursors) lives here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentConfig {
    pub id: String,
    pub name: String,
    /// Optional user-assigned global nickname displayed across UI, prompts, and fallback labels.
    /// Empty/None falls back to canonical `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default)]
    pub description: String,
    /// True ONLY for the primordial `intelligence-hub` agent.
    #[serde(default)]
    pub is_hub: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Whether the async A→B→C self-optimization triad is enabled for this agent (default: true).
    #[serde(default = "default_review_enabled", alias = "coach_enabled")]
    pub review_enabled: bool,
    /// Optional dedicated model for A (审校 · Reviewer). Falls back to agent model / default.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "coach_model"
    )]
    pub reviewer_model: Option<String>,
    /// Optional dedicated model for B (守门 · Guardian). Falls back to reviewer_model / agent model / default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guardian_model: Option<String>,
    /// Optional dedicated model for C (实作 · Builder). Falls back to agent model / default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Default execution engine for this agent's main session (`api` or `acp:<agent_id>`).
    #[serde(default)]
    pub engine: SessionEngine,
    /// Bound P2P device ID for this agent's workspace, files, and API Hands (`None` = local device).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// Optional soft-default working directory on the agent's target device (local or remote path,
    /// e.g. `D:/projects/demo` or `/home/alex/repo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Domain taxonomy category (`office` | `media` | `creative` | `data` | `engineering` | `operations` | `life` | `meta`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    /// Source blueprint ID that spawned or last synced this specialist (for incremental blueprint upgrades).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blueprint_id: Option<String>,
    /// SemVer version of the blueprint at spawn / last sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blueprint_version: Option<String>,
    /// Optional per-agent permission ceiling (`read_only` | `workspace_write`).
    /// Security invariant: may ONLY tighten permissions relative to the host `SecurityPolicy`, never escalate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// Optional legacy persona label (omitted when empty).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub persona: String,
    /// Optional legacy workflow label (omitted when empty).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workflow: String,
    /// Optional fine-grained standalone skill additions beyond mounted plugins.
    #[serde(default)]
    pub extra_skills: Vec<String>,
    /// Explicitly mounted plugin IDs authorized for this agent (e.g. `browser`, `web`, `wecom-aibot`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
    /// Axis 4: Wakeup / background cadence mode.
    #[serde(default)]
    pub trigger: TriggerMode,
    /// Owned project/domain directories (also determines mounted domain memories & skills).
    #[serde(default)]
    pub owned_projects: Vec<String>,
    /// Static peer allowlist for direct collaboration.
    #[serde(default)]
    pub collab_peers: Vec<String>,
    /// Optional custom instructions appended to the compiled system prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl AgentConfig {
    /// Effective human-facing display name: `nickname` (if non-empty) -> `name` (if non-empty) -> `id`.
    pub fn display_name(&self) -> &str {
        if let Some(nick) = self
            .nickname
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return nick;
        }
        let name = self.name.trim();
        if !name.is_empty() {
            name
        } else {
            &self.id
        }
    }

    /// Returns whether this agent explicitly has the given external plugin ID mounted.
    pub fn has_plugin(&self, plugin_id: &str) -> bool {
        let needle = plugin_id.trim();
        if needle.is_empty() {
            return false;
        }
        self.plugins
            .iter()
            .any(|p| p.trim().eq_ignore_ascii_case(needle))
    }

    /// Resolve effective domain category, inferring cleanly from ID & mounted plugins when blank.
    pub fn effective_category(&self) -> String {
        if !self.category.trim().is_empty() {
            return self.category.trim().to_ascii_lowercase();
        }
        infer_agent_category(self.is_hub, &self.id, &self.plugins)
    }

    /// Resolve the optional dedicated model configured for a given triad governance session.
    pub fn model_for_triad_session(&self, session_id: &str) -> Option<&str> {
        match session_id {
            super::session::GUARDIAN_SESSION_ID => self
                .guardian_model
                .as_deref()
                .or(self.reviewer_model.as_deref()),
            super::session::BUILDER_SESSION_ID => self.builder_model.as_deref(),
            _ => self.reviewer_model.as_deref(),
        }
    }

    /// Build the default primordial `intelligence-hub` agent config used on fresh cold start.
    pub fn default_hub() -> Self {
        let now = Utc::now();
        Self {
            id: HUB_AGENT_ID.to_owned(),
            name: "智能中枢".to_owned(),
            nickname: None,
            description:
                "个人专属智能助理、系统大总管与决策守门人：替主人直办日常事务、统筹专家/项目/插件/工单，并拦截代决常规事项、提炼重要决策转交拍板。"
                    .to_owned(),
            is_hub: true,
            model: None,
            review_enabled: true,
            reviewer_model: None,
            guardian_model: None,
            builder_model: None,
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: None,
            category: "meta".to_owned(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: None,
            persona: "hub_architect".to_owned(),
            workflow: "hub_meta_orchestration".to_owned(),
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            trigger: TriggerMode::EventOnly,
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            system_prompt: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn default_audit_officer() -> Self {
        let now = Utc::now();
        Self {
            id: AUDIT_OFFICER_ID.to_owned(),
            name: "审校官".to_owned(),
            nickname: None,
            description:
                "系统进化审校官 (A)：只读取证、复盘各智能体会话与摩擦记录、提出高杠杆演进提案并终审隔离实作产物。"
                    .to_owned(),
            is_hub: false,
            model: None,
            review_enabled: false,
            reviewer_model: None,
            guardian_model: None,
            builder_model: None,
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: None,
            category: "meta".to_owned(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: Some("read_only".to_owned()),
            persona: "triad_reviewer".to_owned(),
            workflow: "state_machine_baton".to_owned(),
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            trigger: TriggerMode::EventOnly,
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            system_prompt: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn default_gate_officer() -> Self {
        let now = Utc::now();
        Self {
            id: GATE_OFFICER_ID.to_owned(),
            name: "守门官".to_owned(),
            nickname: None,
            description:
                "系统进化守门官 (B)：严格只读、默认否决，核验源码契约与关联单测，拦截低价值噪音与风险提案。"
                    .to_owned(),
            is_hub: false,
            model: None,
            review_enabled: false,
            reviewer_model: None,
            guardian_model: None,
            builder_model: None,
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: None,
            category: "meta".to_owned(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: Some("read_only".to_owned()),
            persona: "triad_guardian".to_owned(),
            workflow: "state_machine_baton".to_owned(),
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            trigger: TriggerMode::EventOnly,
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            system_prompt: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn default_build_officer() -> Self {
        let now = Utc::now();
        Self {
            id: BUILD_OFFICER_ID.to_owned(),
            name: "实作官".to_owned(),
            nickname: None,
            description:
                "系统进化实作官 (C)：在隔离暂存区与独立 Git Worktree 内完成 SOP、插件升级或代码补丁实作，并以真实测试通过交付。"
                    .to_owned(),
            is_hub: false,
            model: None,
            review_enabled: false,
            reviewer_model: None,
            guardian_model: None,
            builder_model: None,
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: None,
            category: "meta".to_owned(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: None,
            persona: "triad_builder".to_owned(),
            workflow: "state_machine_baton".to_owned(),
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            trigger: TriggerMode::EventOnly,
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            system_prompt: None,
            created_at: now,
            updated_at: now,
        }
    }
}

pub fn default_review_enabled() -> bool {
    true
}

/// File-backed hot store for `.data/agents/<id>/agent.json`.
#[derive(Clone, Debug)]
pub struct AgentStore {
    paths: DataPaths,
}

impl AgentStore {
    pub fn new(paths: DataPaths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &DataPaths {
        &self.paths
    }

    /// Cold-start bootstrap: guarantees the primordial `intelligence-hub` exists on disk.
    /// Never auto-creates any derived role (e.g. personal-assistant or phone-operator).
    pub fn ensure_hub_bootstrapped(&self) -> Result<AgentConfig, DomainError> {
        std::fs::create_dir_all(self.paths.agents_dir())?;
        std::fs::create_dir_all(self.paths.domains_dir())?;
        match self.get(HUB_AGENT_ID) {
            Ok(hub) => Ok(hub),
            Err(DomainError::AgentNotFound(_)) => {
                let hub = AgentConfig::default_hub();
                self.save(&hub)?;
                Ok(hub)
            }
            Err(err) => Err(err),
        }
    }

    /// Removes legacy standalone governance officer directories (`audit-officer`,
    /// `gate-officer`, `build-officer`) from disk. Triad review now executes as a
    /// per-agent internal state machine (`SessionKind::Review`) without standalone
    /// officer agents.
    pub fn cleanup_legacy_governance_agents(&self) -> Result<Vec<String>, DomainError> {
        let mut removed = Vec::new();
        for id in GOVERNANCE_AGENT_IDS {
            let dir = self.paths.agent_dir(id);
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
                removed.push(id.to_owned());
            }
        }
        Ok(removed)
    }

    /// Legacy compatibility shim: standalone governance officer agents have been
    /// retired in favor of per-agent internal review state machines. Calling this
    /// cleans up any leftover legacy directories and returns an empty list.
    pub fn ensure_governance_agents_bootstrapped(&self) -> Result<Vec<AgentConfig>, DomainError> {
        let _ = self.cleanup_legacy_governance_agents()?;
        Ok(Vec::new())
    }

    pub fn get(&self, id: &str) -> Result<AgentConfig, DomainError> {
        validate_id(id)?;
        let path = self.paths.agent_json_path(id);
        if !path.exists() {
            return Err(DomainError::AgentNotFound(id.to_owned()));
        }
        let raw = std::fs::read_to_string(&path)?;
        let cfg: AgentConfig = serde_json::from_str(&raw)?;
        Ok(cfg)
    }

    pub fn list(&self) -> Result<Vec<AgentConfig>, DomainError> {
        let dir = self.paths.agents_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut agents = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let json_path = entry.path().join("agent.json");
            if !json_path.exists() {
                continue;
            }
            let raw = std::fs::read_to_string(&json_path)?;
            match serde_json::from_str::<AgentConfig>(&raw) {
                Ok(cfg) if is_governance_agent_id(&cfg.id) => continue,
                Ok(cfg) => agents.push(cfg),
                Err(err) => {
                    tracing::warn!(%err, path = %json_path.display(), "skipping malformed agent.json");
                }
            }
        }
        agents.sort_by(|a, b| b.is_hub.cmp(&a.is_hub).then_with(|| a.id.cmp(&b.id)));
        Ok(agents)
    }

    pub fn create(&self, mut cfg: AgentConfig) -> Result<AgentConfig, DomainError> {
        validate_id(&cfg.id)?;
        let path = self.paths.agent_json_path(&cfg.id);
        if path.exists() {
            return Err(DomainError::AgentAlreadyExists(cfg.id));
        }
        let now = Utc::now();
        cfg.created_at = now;
        cfg.updated_at = now;
        self.save(&cfg)?;
        Ok(cfg)
    }

    pub fn save(&self, cfg: &AgentConfig) -> Result<(), DomainError> {
        validate_id(&cfg.id)?;
        std::fs::create_dir_all(self.paths.agent_sessions_dir(&cfg.id))?;
        let path = self.paths.agent_json_path(&cfg.id);
        atomic_write_json(&path, cfg)
    }

    pub fn delete(&self, id: &str) -> Result<(), DomainError> {
        validate_id(id)?;
        if is_protected_system_agent_id(id) {
            return Err(DomainError::ProtectedHub(id.to_owned()));
        }
        let dir = self.paths.agent_dir(id);
        if !dir.exists() {
            return Err(DomainError::AgentNotFound(id.to_owned()));
        }
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn bootstraps_only_intelligence_hub_and_roundtrips_agent_json() {
        let dir = tempdir().unwrap();
        let store = AgentStore::new(DataPaths::from_data_dir(dir.path()));

        let hub = store.ensure_hub_bootstrapped().unwrap();
        assert_eq!(hub.id, HUB_AGENT_ID);
        assert!(hub.is_hub);

        let list = store.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, HUB_AGENT_ID);

        assert!(matches!(
            store.delete(HUB_AGENT_ID),
            Err(DomainError::ProtectedHub(_))
        ));

        let mut derived = AgentConfig::default_hub();
        derived.id = "mijia-lead".into();
        derived.name = "米家项目负责人".into();
        derived.is_hub = false;
        derived.owned_projects = vec!["projects/mijia-hub".into()];
        store.create(derived).unwrap();

        let list = store.list().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, HUB_AGENT_ID);
        assert_eq!(list[1].id, "mijia-lead");
    }

    #[test]
    fn trigger_mode_serializes_clean_three_tiers_and_accepts_legacy_aliases() {
        assert_eq!(
            serde_json::to_string(&TriggerMode::EventOnly).unwrap(),
            "\"event_only\""
        );
        assert_eq!(
            serde_json::to_string(&TriggerMode::ConditionProbe).unwrap(),
            "\"condition_probe\""
        );
        assert_eq!(
            serde_json::to_string(&TriggerMode::ProactivePulse).unwrap(),
            "\"proactive_pulse\""
        );

        assert_eq!(
            serde_json::from_str::<TriggerMode>("\"patrol_probe\"").unwrap(),
            TriggerMode::ConditionProbe
        );
        assert_eq!(
            serde_json::from_str::<TriggerMode>("\"life_pulse\"").unwrap(),
            TriggerMode::ProactivePulse
        );
    }

    #[test]
    fn normalize_workspace_dir_handles_unix_windows_and_empty() {
        assert_eq!(normalize_workspace_dir(None), None);
        assert_eq!(normalize_workspace_dir(Some("   ")), None);
        assert_eq!(
            normalize_workspace_dir(Some(r" D:\projects\demo\ ")),
            Some("D:/projects/demo".into())
        );
        assert_eq!(normalize_workspace_dir(Some(r"D:\")), Some("D:".into()));
        assert_eq!(normalize_workspace_dir(Some("/")), Some("/".into()));
        assert_eq!(
            normalize_workspace_dir(Some("/home/user/repo///")),
            Some("/home/user/repo".into())
        );
    }

    #[test]
    fn hides_and_cleans_up_legacy_governance_agents() {
        let dir = tempdir().unwrap();
        let store = AgentStore::new(DataPaths::from_data_dir(dir.path()));
        store.ensure_hub_bootstrapped().unwrap();
        assert_eq!(store.list().unwrap().len(), 1);

        // Simulate legacy standalone officer dirs on disk.
        store.save(&AgentConfig::default_audit_officer()).unwrap();
        store.save(&AgentConfig::default_gate_officer()).unwrap();
        store.save(&AgentConfig::default_build_officer()).unwrap();

        // `list()` never exposes retired standalone governance agents.
        assert_eq!(store.list().unwrap().len(), 1);

        // Only intelligence-hub remains protected; legacy officers are cleaned up.
        assert!(is_protected_system_agent_id(HUB_AGENT_ID));
        for id in GOVERNANCE_AGENT_IDS {
            assert!(is_governance_agent_id(id));
            assert!(!is_protected_system_agent_id(id));
        }
        let removed = store.cleanup_legacy_governance_agents().unwrap();
        assert_eq!(removed.len(), 3);
        for id in GOVERNANCE_AGENT_IDS {
            assert!(matches!(store.get(id), Err(DomainError::AgentNotFound(_))));
        }

        // Legacy shim stays a safe no-op and never recreates standalone officers.
        let officers = store.ensure_governance_agents_bootstrapped().unwrap();
        assert!(officers.is_empty());
        assert_eq!(store.list().unwrap().len(), 1);

        assert_eq!(
            canonical_governance_agent_id("triad:reviewer"),
            Some(AUDIT_OFFICER_ID)
        );
        assert_eq!(
            canonical_governance_agent_id("triad:guardian"),
            Some(GATE_OFFICER_ID)
        );
        assert_eq!(
            canonical_governance_agent_id("triad:builder"),
            Some(BUILD_OFFICER_ID)
        );
    }

    #[test]
    fn nickname_normalization_display_name_and_legacy_serde() {
        assert_eq!(normalize_agent_nickname(None), None);
        assert_eq!(normalize_agent_nickname(Some("  \n\t ")), None);
        assert_eq!(
            normalize_agent_nickname(Some("  阿墨\n  小助手  ")),
            Some("阿墨 小助手".to_owned())
        );
        let long_nick: String = "字".repeat(40);
        assert_eq!(
            normalize_agent_nickname(Some(&long_nick))
                .as_deref()
                .map(|s| s.chars().count()),
            Some(32)
        );

        let mut hub = AgentConfig::default_hub();
        assert_eq!(hub.display_name(), "智能中枢");
        hub.nickname = Some("阿墨".to_owned());
        assert_eq!(hub.display_name(), "阿墨");
        hub.nickname = Some("   ".to_owned());
        assert_eq!(hub.display_name(), "智能中枢");

        hub.nickname = Some("大管家".to_owned());
        let json = serde_json::to_string(&hub).unwrap();
        assert!(json.contains("\"nickname\":\"大管家\""));
        let parsed: AgentConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.nickname.as_deref(), Some("大管家"));

        // Legacy agent.json without "nickname" field must deserialize cleanly as None.
        let mut legacy_val = serde_json::to_value(&hub).unwrap();
        legacy_val.as_object_mut().unwrap().remove("nickname");
        let legacy: AgentConfig = serde_json::from_value(legacy_val).unwrap();
        assert_eq!(legacy.nickname, None);
        assert_eq!(legacy.display_name(), "智能中枢");
    }
}
