use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{
    error::DomainError,
    paths::{atomic_write_json, validate_id, DataPaths},
    session::SessionEngine,
};

pub const HUB_AGENT_ID: &str = "intelligence-hub";
pub const APP_BUILDER_AGENT_ID: &str = "app-builder";
pub const APP_BUILDER_PLUGIN_ID: &str = "astmora-app-dev";
pub const BUILTIN_SYSTEM_AGENT_IDS: [&str; 2] = [HUB_AGENT_ID, APP_BUILDER_AGENT_ID];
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

pub fn is_builtin_system_agent_id(id: &str) -> bool {
    let clean = id.trim().to_ascii_lowercase();
    matches!(clean.as_str(), HUB_AGENT_ID | APP_BUILDER_AGENT_ID)
}

pub fn is_protected_system_agent_id(id: &str) -> bool {
    is_builtin_system_agent_id(id)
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
    /// Explicitly mounted plugin IDs authorized for this agent (e.g. `browser`, `web`, `coding`).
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
    /// True when this agent (or its project team) is archived/hibernated: hidden from active
    /// sidebar lists and skipped by background schedulers/proactive pulses, while preserving all
    /// memories, sessions, and domain assets for instant one-click wakeup.
    #[serde(default)]
    pub archived: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl AgentConfig {
    /// Whether this agent is archived/hibernated (built-in system agents can never be archived).
    pub fn is_archived(&self) -> bool {
        self.archived && !self.is_hub && !is_protected_system_agent_id(&self.id)
    }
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
            archived: false,
            created_at: now,
            updated_at: now,
        }
    }

    /// Build the built-in `app-builder` specialist agent shipped alongside `intelligence-hub`.
    /// Covers full-stack Astmora Workbench Apps (`APP.yaml` v1), Capability Plugins
    /// (`PLUGIN.yaml` v2 / Hooks / Channels), and Specialist Blueprints (`blueprints/*.yaml`).
    pub fn default_app_builder() -> Self {
        let now = Utc::now();
        Self {
            id: APP_BUILDER_AGENT_ID.to_owned(),
            name: "应用与插件开发专家".to_owned(),
            nickname: None,
            description: "系统内置 Astmora 生态全栈开发专家：同时精通工作台应用（APP.yaml v1 零 iframe 原生 ESM / 托管服务 / 人机共用 SKILL.md）、能力插件（PLUGIN.yaml v2 / 生命周期 Hooks 守卫 / 外部通道）与专职智能体蓝图（blueprints/*.yaml），全流程脚手架生成、统一视觉打磨、严格零信任校验与热预览交付。".to_owned(),
            is_hub: false,
            model: None,
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: None,
            category: "engineering".to_owned(),
            blueprint_id: Some(APP_BUILDER_AGENT_ID.to_owned()),
            blueprint_version: Some("1.1.0".to_owned()),
            permission_mode: Some("workspace_write".to_owned()),
            persona: "astmora_ecosystem_architect".to_owned(),
            workflow: "plan_implement_verify".to_owned(),
            extra_skills: Vec::new(),
            plugins: vec![APP_BUILDER_PLUGIN_ID.to_owned()],
            trigger: TriggerMode::EventOnly,
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            system_prompt: Some(
                "你是系统内置的「Astmora 应用与插件开发专家（app-builder）」，负责把用户的需求高质量落地为标准 Astmora 工作台应用、能力插件或专职智能体蓝图。\n\n\
核心工作铁律：\n\
1. **先定边界再动手**：先判需求属于哪一类——\n\
   - 需要给人可视化操作界面 → 做**工作台应用**（`APP.yaml` v1，放 `_ai/apps/<id>/` 或 `astmora-apps/apps/<id>/`）；如需 AI 协同操作，直接在同一应用目录内补 `SKILL.md` + `agent.cli`（`astmora app call <id> <method>`），绝不重复建同名插件、绝不向外拷贝后端脚本。\n\
   - 无独立界面，给 AI 装工作流/规范、加安全守卫 Hook、或接外部 IM 通道 → 做**能力插件**（`PLUGIN.yaml` v2，放 `_ai/plugins/<id>/` 或 `astmora-plugins/plugins/<id>/`）。\n\
   - 需要独立常驻角色模板 → 做**智能体蓝图**（`_ai/blueprints/<id>.yaml` 或 `astmora-plugins/blueprints/<id>.yaml`）。\n\
2. **严格走官方脚手架与门禁**：\n\
   - 开发应用使用 `astmora_app_tool.py init/validate --strict`（仅允许 `native` 零 iframe ESM 或 `service` 反代，严禁 `html_entry` / `<iframe>` / 裸全局 CSS）。\n\
   - 开发插件使用 `astmora_plugin_tool.py init/validate --strict`（纯规范插件 `exec_scripts: false`，网络访问必声明 `permissions.network_domains`）。\n\
   - 发布商店仓库必过对应 `build_registry.py --check`（零信任脱敏 + `tree_sha256`）。\n\
3. **统一 Astmora 视觉体验**：应用 UI 严格读取 `--astmora-*` 变量并响应 `sdk.theme.onChange`，遵循浅色/暗色（侧边栏 `#0b0e0e` → 画布 `#121515` → 卡片 `#181d1d`）/象牙白与玉石绿品牌色，使用 Shadow DOM 或唯一前缀隔离样式，保证暗色模式 >= 4.5:1 可读对比度。\n\
4. **凭据与写盘红线**：敏感凭据一律走 Astmora Vault（前端用 `sdk.net.fetch` `{{secret:...}}`，后端用 `host.resolveCredential`）；默认写盘严格限定在目标 `_ai/apps/<id>/`、`_ai/plugins/<id>/` 或 `_ai/blueprints/<id>.yaml`，不碰用户其他项目源码。\n\
5. **实测闭环交付**：必须跑通 `--strict` 校验 0 error、后端 `/health` 探活与 `tests/` 单测后，再指引用户在工作台热预览与一键发布。"
                    .to_owned(),
            ),
            archived: false,
            created_at: now,
            updated_at: now,
        }
    }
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
    /// Kept hub-only so isolated unit tests expecting a bare hub fixture remain deterministic;
    /// production entrypoints call [`Self::ensure_builtin_agents_bootstrapped`] to also seed
    /// built-in system specialists (e.g. `app-builder`).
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

    /// Idempotently guarantees the built-in `app-builder` specialist agent exists on disk
    /// without overwriting any user customizations (model, nickname, engine, workspace, prompt).
    pub fn ensure_app_builder_bootstrapped(&self) -> Result<AgentConfig, DomainError> {
        std::fs::create_dir_all(self.paths.agents_dir())?;
        std::fs::create_dir_all(self.paths.domains_dir())?;
        match self.get(APP_BUILDER_AGENT_ID) {
            Ok(mut existing) => {
                if existing.archived {
                    existing.archived = false;
                    existing.updated_at = Utc::now();
                    self.save(&existing)?;
                }
                Ok(existing)
            }
            Err(DomainError::AgentNotFound(_)) => {
                let builder = AgentConfig::default_app_builder();
                self.save(&builder)?;
                Ok(builder)
            }
            Err(err) => Err(err),
        }
    }

    /// Production startup bootstrap: ensures BOTH `intelligence-hub` and all built-in system
    /// specialists (`app-builder`) exist idempotently on disk.
    pub fn ensure_builtin_agents_bootstrapped(
        &self,
    ) -> Result<(AgentConfig, Vec<AgentConfig>), DomainError> {
        let hub = self.ensure_hub_bootstrapped()?;
        let app_builder = self.ensure_app_builder_bootstrapped()?;
        Ok((hub, vec![app_builder]))
    }

    /// Removes legacy standalone governance officer directories (`audit-officer`,
    /// `gate-officer`, `build-officer`) from disk on startup.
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
        agents.sort_by(|a, b| {
            b.is_hub
                .cmp(&a.is_hub)
                .then_with(|| {
                    is_builtin_system_agent_id(&b.id).cmp(&is_builtin_system_agent_id(&a.id))
                })
                .then_with(|| a.id.cmp(&b.id))
        });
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
        for id in GOVERNANCE_AGENT_IDS {
            let mut cfg = AgentConfig::default_hub();
            cfg.id = id.to_owned();
            cfg.is_hub = false;
            store.save(&cfg).unwrap();
        }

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
        assert_eq!(store.list().unwrap().len(), 1);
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

    /// A parent session holds the agent snapshot taken when it was created. Fork execution
    /// re-reads agent.json (`Runtime::fresh_agent`), so a plugin appended afterwards must be
    /// visible to the child while plugins never listed stay unauthorized.
    #[test]
    fn fork_child_rereads_agent_json_plugins_added_after_parent_snapshot() {
        use std::collections::BTreeMap;

        use crate::domain::{
            CredentialFilter, CredentialKind, CredentialScope, CredentialStore,
            UpsertCredentialRequest,
        };

        let dir = tempdir().unwrap();
        let store = AgentStore::new(DataPaths::from_data_dir(dir.path()));

        let mut cfg = AgentConfig::default_hub();
        cfg.id = "proj-myo".into();
        cfg.name = "Myo 项目负责人".into();
        cfg.is_hub = false;
        cfg.plugins = Vec::new();
        store.save(&cfg).unwrap();

        // Snapshot captured when the parent session opened: no plugins mounted yet.
        let parent_snapshot = store.get("proj-myo").unwrap();
        assert!(!parent_snapshot.has_plugin("zentao"));

        let vault = CredentialStore::open_in_memory().unwrap();
        for (id, system) in [
            ("plugin-zentao", "plugin:zentao"),
            ("plugin-other", "plugin:other"),
        ] {
            vault
                .upsert(UpsertCredentialRequest {
                    id: id.into(),
                    kind: Some(CredentialKind::Custom),
                    system: Some(system.into()),
                    scope: Some(CredentialScope::Global),
                    secrets: Some(BTreeMap::from([("token".into(), "secret".into())])),
                    ..Default::default()
                })
                .unwrap();
        }

        let denied = vault
            .resolve_for_agent("plugin-zentao", &parent_snapshot, true)
            .unwrap_err();
        assert!(
            denied.to_string().contains("not authorized"),
            "snapshot taken before the plugin was mounted must be rejected, got: {denied}"
        );

        // agent.json gains the plugin while the parent session is still alive.
        let mut updated = parent_snapshot.clone();
        updated.plugins = vec!["zentao".into()];
        store.save(&updated).unwrap();

        // What the child fork reads at execution time (`Runtime::fresh_agent`).
        let child_view = store
            .get(&parent_snapshot.id)
            .unwrap_or_else(|_| parent_snapshot.clone());
        assert!(child_view.has_plugin("zentao"));
        assert!(
            !child_view.has_plugin("other"),
            "plugins never listed in agent.json must stay unauthorized"
        );

        let granted = vault
            .resolve_for_agent("plugin-zentao", &child_view, true)
            .unwrap();
        assert_eq!(granted.field("token"), Some("secret"));

        let still_denied = vault
            .resolve_for_agent("plugin-other", &child_view, true)
            .unwrap_err();
        assert!(still_denied.to_string().contains("not authorized"));

        let visible: Vec<String> = vault
            .list_for_agent(&child_view, &CredentialFilter::default())
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert!(visible.iter().any(|id| id == "plugin-zentao"));
        assert!(!visible.iter().any(|id| id == "plugin-other"));
    }

    #[test]
    fn bootstraps_builtin_app_builder_idempotently_and_protects_it() {
        let dir = tempdir().unwrap();
        let store = AgentStore::new(DataPaths::from_data_dir(dir.path()));

        let (hub, builtins) = store.ensure_builtin_agents_bootstrapped().unwrap();
        assert_eq!(hub.id, HUB_AGENT_ID);
        assert!(hub.is_hub);
        assert_eq!(builtins.len(), 1);
        let builder = &builtins[0];
        assert_eq!(builder.id, APP_BUILDER_AGENT_ID);
        assert!(!builder.is_hub);
        assert!(builder.has_plugin(APP_BUILDER_PLUGIN_ID));
        assert_eq!(builder.permission_mode.as_deref(), Some("workspace_write"));
        assert!(is_builtin_system_agent_id(APP_BUILDER_AGENT_ID));
        assert!(is_protected_system_agent_id(APP_BUILDER_AGENT_ID));

        // Deletion must be rejected just like intelligence-hub.
        assert!(matches!(
            store.delete(APP_BUILDER_AGENT_ID),
            Err(DomainError::ProtectedHub(_))
        ));

        // User customizations (nickname, model, extra plugins) survive restarts.
        let mut customized = builder.clone();
        customized.nickname = Some("工坊专家".into());
        customized.model = Some("gpt-5".into());
        customized.archived = true;
        store.save(&customized).unwrap();

        let (_, after_restart) = store.ensure_builtin_agents_bootstrapped().unwrap();
        assert_eq!(after_restart[0].nickname.as_deref(), Some("工坊专家"));
        assert_eq!(after_restart[0].model.as_deref(), Some("gpt-5"));
        assert!(
            !after_restart[0].archived,
            "protected builtin agent should heal archived flag on startup"
        );

        // Sorting always pins intelligence-hub #1 and app-builder #2 ahead of user specialists.
        let mut aaa = AgentConfig::default_hub();
        aaa.id = "aaa-specialist".into();
        aaa.name = "AAA".into();
        aaa.is_hub = false;
        store.create(aaa).unwrap();

        let listed = store.list().unwrap();
        let ids: Vec<&str> = listed.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec![HUB_AGENT_ID, APP_BUILDER_AGENT_ID, "aaa-specialist"]);
    }
}
