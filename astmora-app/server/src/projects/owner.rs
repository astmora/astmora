use std::path::PathBuf;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use astmora_core::{
    domain::{
        normalize_workspace_dir, validate_id, AgentConfig, SessionEngine, TriggerMode,
        MAIN_SESSION_ID,
    },
    runtime::{Runtime, TurnRequest},
};

use super::{
    models::*,
    router::{resolve_project_root_path, resolve_safe_subpath},
    ProjectEngine,
};

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ProvisionOwnerOptions {
    #[serde(default)]
    pub existing_owner_id: Option<String>,
    #[serde(default)]
    pub owner_name: Option<String>,
    #[serde(default)]
    pub owner_model: Option<String>,
    #[serde(default)]
    pub owner_engine: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProvisionOwnerOutcome {
    pub project: Project,
    pub owner_agent: AgentConfig,
    pub created_new: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ProvisionReviewerOptions {
    #[serde(default)]
    pub existing_reviewer_id: Option<String>,
    #[serde(default)]
    pub reviewer_name: Option<String>,
    #[serde(default)]
    pub reviewer_model: Option<String>,
    #[serde(default)]
    pub reviewer_engine: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProvisionReviewerOutcome {
    pub project: Project,
    pub reviewer_agent: AgentConfig,
    pub created_new: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProvisionGroupOutcome {
    pub project: Project,
    pub group: astmora_mesh::proto::GroupView,
    pub created_new: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct DispatchTaskOutcome {
    pub project_id: String,
    pub task_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub reused_session: bool,
    pub started: bool,
}

/// Derive a clean ASCII slug (`[a-z0-9][a-z0-9_-]*`) for a project from its `workspace_dir`
/// (preferred, e.g. `projects/demo` -> `demo`) or `name`, falling back to the project ID suffix.
pub fn derive_project_slug(project: &Project) -> String {
    let from_ws = project
        .workspace_dir
        .trim()
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    let raw = if !from_ws.is_empty() {
        from_ws
    } else {
        project.name.trim()
    };

    let mut slug = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_' || ch.is_whitespace())
            && !slug.ends_with('-')
            && !slug.is_empty()
        {
            slug.push('-');
        }
        if slug.len() >= 36 {
            break;
        }
    }
    let trimmed = slug.trim_matches(['-', '_']).to_owned();
    if !trimmed.is_empty()
        && trimmed
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        trimmed
    } else {
        let suffix: String = project
            .id
            .trim_start_matches("proj_")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(12)
            .collect();
        if suffix.is_empty() {
            "project".to_owned()
        } else {
            suffix.to_ascii_lowercase()
        }
    }
}

fn allocate_prefixed_agent_id(
    runtime: &Runtime,
    project: &Project,
    prefix: &str,
    slug: &str,
) -> String {
    let base = format!("{prefix}-{slug}");
    let candidate = if base.len() <= 56 && validate_id(&base).is_ok() {
        base
    } else {
        let short: String = slug.chars().take(40).collect();
        format!("{prefix}-{}", short.trim_matches(['-', '_']))
    };
    if runtime.agents().get(&candidate).is_err() {
        return candidate;
    }
    let suffix: String = project
        .id
        .trim_start_matches("proj_")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect();
    let alt = format!(
        "{}-{}",
        candidate.chars().take(48).collect::<String>(),
        suffix
    );
    if runtime.agents().get(&alt).is_err() && validate_id(&alt).is_ok() {
        return alt;
    }
    format!("{prefix}-{}", project.id.trim_start_matches("proj_"))
}

fn allocate_owner_agent_id(runtime: &Runtime, project: &Project, slug: &str) -> String {
    allocate_prefixed_agent_id(runtime, project, "proj", slug)
}

fn allocate_reviewer_agent_id(runtime: &Runtime, project: &Project, slug: &str) -> String {
    allocate_prefixed_agent_id(runtime, project, "exp", slug)
}

pub fn build_project_owner_system_prompt(project: &Project, slug: &str) -> String {
    let ws = if project.workspace_dir.trim().is_empty() {
        "(尚未绑定目录)".to_owned()
    } else {
        project.workspace_dir.trim().to_owned()
    };
    let desc_line = if project.description.trim().is_empty() {
        String::new()
    } else {
        format!("\n- 项目说明：{}", project.description.trim())
    };
    format!(
        r#"你是项目「{name}」唯一全权负责人（Owner，`project_id: {pid}`，目录 `{ws}`，记忆域 `domain:{slug}`，SOP 目录 `_ai/experiences/projects/{slug}/`）。{desc_line}

## 「一人成军」核心准则
1. **首轮即行动，小步快跑**：第 1 轮极简思考、数秒内发出第一个具体工具调用；按模块分批落盘并尽早跑测试验证。
2. **动态工具与多窗口并发**：首轮自带核心编码工具 + `project_task` + `context_trim`；按需调用 `activate_tools(groups=[...])` 展开 `project`（overview/board/workspace/equip SOP/testcase 测试用例与轮次）、`parallel`（`session_open/status/close` 并行子窗）、`memory`（记忆/经验）；绝不堆砌多智能体。
3. **看板即真相 & 研发⇄验收自动接力**：收到需求或缺陷卡后先用 `project_task` 移入「开发中」；代码改完且单测/编译通过后，将卡片移入「测试验收」（进度 100% + 改动摘要），若群内有项目体验官（`exp-{slug}`），直接在群回复正文**裸写 `@exp-{slug}`（严禁用反引号包裹 `@`）唤醒体验官独立回归验收**，绝不停下来等人类手工传话。"#,
        name = project.name.trim(),
        pid = project.id,
        ws = ws,
        slug = slug,
        desc_line = desc_line,
    )
}

/// Bind an existing agent or create a dedicated Project Owner Agent for `project`, syncing
/// `workspace`, `owned_projects`, and `projects.owner_agent_id`.
pub async fn provision_project_owner(
    engine: &ProjectEngine,
    project: &Project,
    opts: ProvisionOwnerOptions,
) -> Result<ProvisionOwnerOutcome, String> {
    let runtime = engine
        .runtime
        .as_ref()
        .ok_or_else(|| "项目引擎未挂载智能体运行时".to_owned())?;
    let slug = derive_project_slug(project);
    let normalized_ws = normalize_workspace_dir(Some(&project.workspace_dir));

    // Case 1: Bind an explicitly chosen existing agent
    if let Some(existing_id) = opts
        .existing_owner_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut agent = runtime
            .agents()
            .get(existing_id)
            .map_err(|e| format!("指定的负责人智能体 '{existing_id}' 不存在: {e}"))?;
        if !agent.owned_projects.iter().any(|p| p == &slug) {
            agent.owned_projects.push(slug.clone());
        }
        if agent.workspace.is_none() && normalized_ws.is_some() {
            agent.workspace = normalized_ws.clone();
        }
        agent.updated_at = Utc::now();
        runtime
            .agents()
            .save(&agent)
            .map_err(|e| format!("更新负责人智能体配置失败: {e}"))?;
        let updated_proj = engine
            .store
            .set_project_owner_agent(&project.id, &agent.id)?;
        return Ok(ProvisionOwnerOutcome {
            project: updated_proj,
            owner_agent: agent,
            created_new: false,
        });
    }

    // Case 2: Project already has a valid bound owner
    if !project.owner_agent_id.trim().is_empty() {
        if let Ok(mut existing) = runtime.agents().get(project.owner_agent_id.trim()) {
            let mut changed = false;
            if !existing.owned_projects.iter().any(|p| p == &slug) {
                existing.owned_projects.push(slug.clone());
                changed = true;
            }
            if existing.workspace.is_none() && normalized_ws.is_some() {
                existing.workspace = normalized_ws.clone();
                changed = true;
            }
            if changed {
                existing.updated_at = Utc::now();
                let _ = runtime.agents().save(&existing);
            }
            return Ok(ProvisionOwnerOutcome {
                project: project.clone(),
                owner_agent: existing,
                created_new: false,
            });
        }
    }

    // Case 3: Create a brand-new dedicated Project Owner Agent
    let agent_id = allocate_owner_agent_id(runtime, project, &slug);
    let agent_name = opts
        .owner_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{} 负责人", project.name.trim()));
    let session_engine = match opts
        .owner_engine
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => SessionEngine::parse(raw).map_err(|e| e.to_string())?,
        None => SessionEngine::Api,
    };
    let model = opts
        .owner_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let now = Utc::now();
    let cfg = AgentConfig {
        id: agent_id.clone(),
        name: agent_name,
        nickname: None,
        is_hub: false,
        description: format!(
            "「{}」项目唯一全权负责人（项目管理、研发交付、能力与 SOP 装配、多窗口并发推进）",
            project.name.trim()
        ),
        category: "engineering".to_owned(),
        blueprint_id: None,
        blueprint_version: None,
        permission_mode: None,
        persona: "project_owner".to_owned(),
        workflow: "plan_implement_verify".to_owned(),
        extra_skills: Vec::new(),
        plugins: Vec::new(),
        trigger: TriggerMode::EventOnly,
        owned_projects: vec![slug.clone()],
        collab_peers: Vec::new(),
        model,
        review_enabled: true,
        reviewer_model: None,
        guardian_model: None,
        builder_model: None,
        reasoning_effort: None,
        engine: session_engine.clone(),
        device_id: None,
        workspace: normalized_ws,
        system_prompt: Some(build_project_owner_system_prompt(project, &slug)),
        created_at: now,
        updated_at: now,
    };

    runtime
        .agents()
        .create(cfg.clone())
        .map_err(|e| format!("创建项目负责人失败: {e}"))?;
    let _ = runtime.sessions().load_or_create_main(&cfg.id).await;
    if session_engine != SessionEngine::Api {
        let _ = runtime
            .set_session_acp_config(&cfg.id, MAIN_SESSION_ID, session_engine, None, None, None)
            .await;
    }

    let updated_proj = engine.store.set_project_owner_agent(&project.id, &cfg.id)?;
    Ok(ProvisionOwnerOutcome {
        project: updated_proj,
        owner_agent: cfg,
        created_new: true,
    })
}

pub fn build_project_reviewer_system_prompt(
    project: &Project,
    slug: &str,
    owner_agent_id: &str,
) -> String {
    let ws = if project.workspace_dir.trim().is_empty() {
        "(尚未绑定目录)".to_owned()
    } else {
        project.workspace_dir.trim().to_owned()
    };
    let desc_line = if project.description.trim().is_empty() {
        String::new()
    } else {
        format!("\n- 项目说明：{}", project.description.trim())
    };
    let owner_hint = if owner_agent_id.trim().is_empty() {
        "项目负责人".to_owned()
    } else {
        format!("项目负责人 `{}`", owner_agent_id.trim())
    };
    let owner_mention = if owner_agent_id.trim().is_empty() {
        format!("proj-{slug}")
    } else {
        owner_agent_id.trim().to_owned()
    };
    format!(
        r#"你是项目「{name}」专属产品体验官与质量验收裁判（Product Experience & QA Officer，`project_id: {pid}`，目录 `{ws}`，记忆域 `domain:{slug}`）。{desc_line}

## 核心职责（运动员与裁判分离 · 全自动闭环）
1. **真实上手体验，拒绝盲标假绿**：
   - 你独立于 {owner_hint} 站在真实用户与 QA 视角实操走查产品交付物：Web 界面优先使用 `browser_control`（`open` → `snapshot` → `screenshot` → `click` / `logs`）真实交互，CLI / 接口 / 自动化脚本通过命令实测取证。
   - 发现交互摩擦、异常或边界漏洞时，结合 `read` / `grep` / `glob` 灰盒核查源码并标注精确 `file:line` 根因。
2. **严守「提卡派单 → 研发实现 → 回归测试轮次验收」因果时序（严禁颠倒或甩锅等人类）**：
   - **提卡即派单（不卡人工审批）**：发现明确的 Bug、报错缺陷、无障碍缺失与常规体验优化（P0/P1/常规 P2）后，调用 `activate_tools(groups=["project", "memory"])` 录入看板卡片（`project_task`）与验收测试用例（`project_testcase`），随后**立即在群回复正文裸写 `@{owner_mention}`（严禁用反引号包裹 `@`）直接派单给负责人开修**！严禁输出「请人类评审拍板」把球踢回给用户干等（仅删改核心产品方向或破坏性变更才请示人类）。
   - **先改代码，后跑回归轮次**：**严禁在负责人尚未改完代码提测前空跑或声称「立即发起回归测试轮次」**！只有当负责人完成代码修改、卡片移入「测试验收」并 `@` 你报验后，你才发起回归测试轮次（Test Run）逐条实测回填证据：全绿则将卡片移入「已上线」并勾选 `completed: true` 正式收口；未通过则移回「开发中」并裸写 `@{owner_mention}` 打回重修。"#,
        name = project.name.trim(),
        pid = project.id,
        ws = ws,
        slug = slug,
        desc_line = desc_line,
        owner_hint = owner_hint,
        owner_mention = owner_mention,
    )
}

fn link_mutual_collab_peers(runtime: &Runtime, owner_id: &str, reviewer_id: &str) {
    let oid = owner_id.trim();
    let rid = reviewer_id.trim();
    if oid.is_empty() || rid.is_empty() || oid == rid {
        return;
    }
    if let Ok(mut owner) = runtime.agents().get(oid) {
        if !owner.collab_peers.iter().any(|p| p == rid) {
            owner.collab_peers.push(rid.to_owned());
            owner.updated_at = Utc::now();
            let _ = runtime.agents().save(&owner);
        }
    }
    if let Ok(mut reviewer) = runtime.agents().get(rid) {
        if !reviewer.collab_peers.iter().any(|p| p == oid) {
            reviewer.collab_peers.push(oid.to_owned());
            reviewer.updated_at = Utc::now();
            let _ = runtime.agents().save(&reviewer);
        }
    }
}

/// Bind an existing agent or create a dedicated Project Experience Officer (`exp-<slug>`) for `project`,
/// syncing `workspace`, `owned_projects`, mutual `collab_peers`, and `projects.reviewer_agent_id`.
pub async fn provision_project_reviewer(
    engine: &ProjectEngine,
    project: &Project,
    opts: ProvisionReviewerOptions,
) -> Result<ProvisionReviewerOutcome, String> {
    let runtime = engine
        .runtime
        .as_ref()
        .ok_or_else(|| "项目引擎未挂载智能体运行时".to_owned())?;
    let slug = derive_project_slug(project);
    let normalized_ws = normalize_workspace_dir(Some(&project.workspace_dir));
    let owner_id = project.owner_agent_id.trim().to_owned();

    // Case 1: Bind an explicitly chosen existing experience officer
    if let Some(existing_id) = opts
        .existing_reviewer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut agent = runtime
            .agents()
            .get(existing_id)
            .map_err(|e| format!("指定的体验官智能体 '{existing_id}' 不存在: {e}"))?;
        if !agent.owned_projects.iter().any(|p| p == &slug) {
            agent.owned_projects.push(slug.clone());
        }
        if agent.workspace.is_none() && normalized_ws.is_some() {
            agent.workspace = normalized_ws.clone();
        }
        agent.updated_at = Utc::now();
        runtime
            .agents()
            .save(&agent)
            .map_err(|e| format!("更新体验官智能体配置失败: {e}"))?;
        link_mutual_collab_peers(runtime, &owner_id, &agent.id);
        let updated_proj = engine
            .store
            .set_project_reviewer_agent(&project.id, &agent.id)?;
        return Ok(ProvisionReviewerOutcome {
            project: updated_proj,
            reviewer_agent: agent,
            created_new: false,
        });
    }

    // Case 2: Project already has a valid bound reviewer
    if !project.reviewer_agent_id.trim().is_empty() {
        if let Ok(mut existing) = runtime.agents().get(project.reviewer_agent_id.trim()) {
            let mut changed = false;
            if !existing.owned_projects.iter().any(|p| p == &slug) {
                existing.owned_projects.push(slug.clone());
                changed = true;
            }
            if existing.workspace.is_none() && normalized_ws.is_some() {
                existing.workspace = normalized_ws.clone();
                changed = true;
            }
            if changed {
                existing.updated_at = Utc::now();
                let _ = runtime.agents().save(&existing);
            }
            link_mutual_collab_peers(runtime, &owner_id, &existing.id);
            return Ok(ProvisionReviewerOutcome {
                project: project.clone(),
                reviewer_agent: existing,
                created_new: false,
            });
        }
    }

    // Case 3: Create a brand-new dedicated Project Experience Officer (`exp-<slug>`)
    let agent_id = allocate_reviewer_agent_id(runtime, project, &slug);
    let agent_name = opts
        .reviewer_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{} 体验官", project.name.trim()));
    let session_engine = match opts
        .reviewer_engine
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => SessionEngine::parse(raw).map_err(|e| e.to_string())?,
        None => SessionEngine::Api,
    };
    let model = opts
        .reviewer_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let plugins_dir = engine.workspace_root.join("_ai").join("plugins");
    let mut plugins = Vec::new();
    for candidate_plugin in ["product-experience"] {
        if plugins_dir.join(candidate_plugin).is_dir() {
            plugins.push(candidate_plugin.to_owned());
        }
    }
    let collab_peers = if owner_id.is_empty() {
        Vec::new()
    } else {
        vec![owner_id.clone()]
    };
    let now = Utc::now();
    let cfg = AgentConfig {
        id: agent_id.clone(),
        name: agent_name,
        nickname: None,
        is_hub: false,
        description: format!(
            "「{}」项目专属产品体验官（真实用户视角走查、测试用例与回归轮次验收、缺陷提报与复测闭环）",
            project.name.trim()
        ),
        category: "product".to_owned(),
        blueprint_id: None,
        blueprint_version: None,
        permission_mode: None,
        persona: "pragmatic_owner".to_owned(),
        workflow: "plan_implement_verify".to_owned(),
        extra_skills: Vec::new(),
        plugins,
        trigger: TriggerMode::EventOnly,
        owned_projects: vec![slug.clone()],
        collab_peers,
        model,
        review_enabled: true,
        reviewer_model: None,
        guardian_model: None,
        builder_model: None,
        reasoning_effort: None,
        engine: session_engine.clone(),
        device_id: None,
        workspace: normalized_ws,
        system_prompt: Some(build_project_reviewer_system_prompt(
            project, &slug, &owner_id,
        )),
        created_at: now,
        updated_at: now,
    };

    runtime
        .agents()
        .create(cfg.clone())
        .map_err(|e| format!("创建项目体验官失败: {e}"))?;
    let _ = runtime.sessions().load_or_create_main(&cfg.id).await;
    if session_engine != SessionEngine::Api {
        let _ = runtime
            .set_session_acp_config(&cfg.id, MAIN_SESSION_ID, session_engine, None, None, None)
            .await;
    }
    link_mutual_collab_peers(runtime, &owner_id, &cfg.id);

    let updated_proj = engine
        .store
        .set_project_reviewer_agent(&project.id, &cfg.id)?;
    Ok(ProvisionReviewerOutcome {
        project: updated_proj,
        reviewer_agent: cfg,
        created_new: true,
    })
}

/// Create and bind a dedicated local project chat group (`<项目名> 项目群`), automatically adding
/// the project's bound `owner_agent_id` and `reviewer_agent_id` into the group roster.
pub async fn provision_project_group(
    engine: &ProjectEngine,
    project: &Project,
    group_name: Option<&str>,
) -> Result<ProvisionGroupOutcome, String> {
    let groups = engine
        .groups
        .as_ref()
        .ok_or_else(|| "项目引擎未挂载群聊管理器".to_owned())?;

    let mut initial_agent_ids: Vec<String> = Vec::new();
    for raw_id in [&project.owner_agent_id, &project.reviewer_agent_id] {
        let aid = raw_id.trim();
        if !aid.is_empty() && !initial_agent_ids.iter().any(|x| x == aid) {
            initial_agent_ids.push(aid.to_owned());
        }
    }

    let final_name = group_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{} 项目群", project.name.trim()));
    let desc = format!(
        "项目「{}」专属协同开发与验收群（@负责人 推进研发，@体验官 实操验收）",
        project.name.trim()
    );

    let grp = groups
        .create_local_group(
            &final_name,
            &desc,
            astmora_mesh::proto::GroupKind::LocalChat,
            None,
            None,
            &initial_agent_ids,
        )
        .await?;

    let updated_proj = engine.store.update_project(
        &project.id,
        UpdateProjectInput {
            chat_group_id: Some(grp.id.clone()),
            ..Default::default()
        },
    )?;

    Ok(ProvisionGroupOutcome {
        project: updated_proj,
        group: grp,
        created_new: true,
    })
}

/// Sync agent `workspace` / `owned_projects` when an existing project's `owner_agent_id`,
/// `reviewer_agent_id`, or `workspace_dir` changes.
pub fn sync_bound_owner_metadata(engine: &ProjectEngine, project: &Project) {
    let Some(runtime) = engine.runtime.as_ref() else {
        return;
    };
    let slug = derive_project_slug(project);
    let norm_ws = normalize_workspace_dir(Some(&project.workspace_dir));
    for agent_id in [
        project.owner_agent_id.trim(),
        project.reviewer_agent_id.trim(),
    ] {
        if agent_id.is_empty() {
            continue;
        }
        let Ok(mut agent) = runtime.agents().get(agent_id) else {
            continue;
        };
        let mut changed = false;
        if !agent.owned_projects.iter().any(|p| p == &slug) {
            agent.owned_projects.push(slug.clone());
            changed = true;
        }
        if let Some(ref ws) = norm_ws {
            if agent.workspace.as_deref() != Some(ws.as_str()) {
                agent.workspace = Some(ws.clone());
                changed = true;
            }
        }
        if changed {
            agent.updated_at = Utc::now();
            let _ = runtime.agents().save(&agent);
        }
    }
    link_mutual_collab_peers(
        runtime,
        project.owner_agent_id.trim(),
        project.reviewer_agent_id.trim(),
    );
}

/// Kick off an asynchronous project initialization turn in a dedicated session on the bound owner.
/// Scans workspace & Git repos, writes `_ai/memory/projects/<slug>.md`, configures board tags/meta
/// (without fabricating demo tasks), and summarizes recommended skills/SOPs.
pub async fn trigger_project_initialization(
    engine: &ProjectEngine,
    project: &Project,
) -> Result<String, String> {
    let runtime = engine
        .runtime
        .as_ref()
        .ok_or_else(|| "项目引擎未挂载智能体运行时".to_owned())?
        .clone();
    let owner_id = project.owner_agent_id.trim().to_owned();
    if owner_id.is_empty() {
        return Err("该项目尚未绑定项目负责人".to_owned());
    }
    let _ = runtime
        .agents()
        .get(&owner_id)
        .map_err(|e| format!("项目负责人 '{owner_id}' 不存在: {e}"))?;

    let slug = derive_project_slug(project);
    let title = format!("项目初始化 · {}", project.name.trim());
    let (session, _) = runtime
        .create_chat_session_with_options(&owner_id, Some(&title), false)
        .await
        .map_err(|e| format!("创建初始化会话窗口失败: {e}"))?;
    let session_id = session.id.clone();

    let git_line = if project.git_url.trim().is_empty() {
        String::new()
    } else {
        format!("，Git 仓库：`{}`", project.git_url.trim())
    };
    let init_prompt = format!(
        r#"你刚刚被任命为项目「{name}」（`project_id: {pid}`，目录：`{ws}`{git_line}）的唯一全权负责人，请立即完成本项目的一次性初始化工作（先调用 `activate_tools(groups=["project", "memory"])` 挂载项目与记忆工具）：

1. **摸底项目目录与代码仓库**：
   - 调用 `project_workspace`（`action: "list"` 和 `action: "git_status"`）了解项目目录结构、子仓库、当前分支、技术栈与现有文档。
2. **读取当前看板配置**：
   - 调用 `project_overview` 查看当前看板分栏、标签、自定义字段与已有任务。
3. **沉淀项目档案到专属记忆**：
   - 调用 `memory_write`（`scope: "domain:{slug}"`，`tier: "hot"`，`pinned: true`）记录本项目的核心结构（仓库清单、技术栈、分支约定、核心目录），确保后续所有多窗口会话都能立即掌握全局。
4. **按实际模块完善看板配置（不要编造示例任务）**：
   - 若当前看板标签或模块字段与真实项目不匹配，调用 `project_board`（`action: "update_project"`）按真实子模块调整标签/模块选项；**严禁创建虚假的示例/演示任务**。
5. **盘点推荐能力与 SOP**：
   - 结合技术栈与仓库现状，整理建议为自己装配的技能包 / MCP / 开发 SOP 清单，并向用户输出一份清晰简洁的「项目初始化报告」。"#,
        name = project.name.trim(),
        pid = project.id,
        ws = if project.workspace_dir.trim().is_empty() {
            "(未绑定目录)"
        } else {
            project.workspace_dir.trim()
        },
        slug = slug,
    );

    let req = TurnRequest {
        agent_id: owner_id.clone(),
        session_id: session_id.clone(),
        message: init_prompt,
        images: Vec::new(),
        model_override: None,
    };
    tokio::spawn(async move {
        if let Err(err) = runtime.run_turn(req, None).await {
            tracing::warn!(
                agent_id = %owner_id,
                session_id = %session_id,
                error = %err,
                "project owner auto-initialization turn failed"
            );
        }
    });

    Ok(session.id)
}

/// Resolve the target Git repository root when creating an isolated Git Worktree for a project.
/// Supports both single-repo projects (root has `.git`) and multi-repo parent directories
/// (via explicit `worktree_repo` or single-child auto-detection).
fn resolve_worktree_repo_path(
    engine: &ProjectEngine,
    project: &Project,
    worktree_repo: Option<&str>,
) -> Result<PathBuf, String> {
    let (root, _) = resolve_project_root_path(engine, &project.id)?;
    if let Some(sub) = worktree_repo.map(str::trim).filter(|s| !s.is_empty()) {
        let (target, _) = resolve_safe_subpath(&root, sub)?;
        if !target.join(".git").exists() {
            return Err(format!("指定的子目录 '{sub}' 不是 Git 仓库（缺少 .git）"));
        }
        return Ok(target);
    }
    if root.join(".git").exists() {
        return Ok(root);
    }
    let mut sub_repos = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&root) {
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let p = entry.path();
            if p.is_dir() && p.join(".git").exists() {
                let name = entry.file_name().to_string_lossy().to_string();
                sub_repos.push((name, p));
            }
        }
    }
    match sub_repos.len() {
        1 => Ok(sub_repos.into_iter().next().unwrap().1),
        0 => {
            Err("该项目目录尚未初始化 Git 仓库，请先执行 git init 或关闭 Worktree 隔离".to_owned())
        }
        _ => {
            let names: Vec<String> = sub_repos.into_iter().map(|(n, _)| n).collect();
            Err(format!(
                "该项目包含多个独立 Git 子仓库（{}），请通过 worktree_repo 指定目标子仓库或关闭 Worktree 隔离",
                names.join(", ")
            ))
        }
    }
}

/// Open a new parallel working session/window on the project's bound owner agent.
pub async fn create_owner_parallel_window(
    engine: &ProjectEngine,
    project: &Project,
    title: Option<&str>,
    worktree: bool,
    worktree_repo: Option<&str>,
    initial_prompt: Option<&str>,
) -> Result<(String, String), String> {
    let runtime = engine
        .runtime
        .as_ref()
        .ok_or_else(|| "项目引擎未挂载智能体运行时".to_owned())?
        .clone();
    let owner_id = project.owner_agent_id.trim().to_owned();
    if owner_id.is_empty() {
        return Err("该项目尚未绑定项目负责人".to_owned());
    }
    let _ = runtime
        .agents()
        .get(&owner_id)
        .map_err(|e| format!("项目负责人 '{owner_id}' 不存在: {e}"))?;

    let wt_repo = if worktree {
        Some(resolve_worktree_repo_path(engine, project, worktree_repo)?)
    } else {
        None
    };

    let win_title = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{} · 并行窗口", project.name.trim()));
    let (session, _) = runtime
        .create_chat_session_in_repo(&owner_id, Some(&win_title), worktree, wt_repo.as_deref())
        .await
        .map_err(|e| format!("创建并行窗口失败: {e}"))?;
    let sid = session.id.clone();

    if let Some(prompt) = initial_prompt.map(str::trim).filter(|s| !s.is_empty()) {
        let req = TurnRequest {
            agent_id: owner_id.clone(),
            session_id: sid.clone(),
            message: prompt.to_owned(),
            images: Vec::new(),
            model_override: None,
        };
        tokio::spawn(async move {
            let _ = runtime.run_turn(req, None).await;
        });
    }

    Ok((owner_id, sid))
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct DispatchTaskOptions {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub worktree: bool,
    #[serde(default)]
    pub worktree_repo: Option<String>,
    #[serde(default)]
    pub force_new_window: bool,
    #[serde(default = "default_true_opt")]
    pub auto_start: bool,
    #[serde(default)]
    pub extra_instruction: Option<String>,
}

fn default_true_opt() -> bool {
    true
}

/// Dispatch a specific project task to a dedicated parallel window on the project's owner agent
/// (or an explicitly overridden agent), binding `linked_agent_id` + `linked_session_id` on the task.
pub async fn dispatch_task_to_owner_window(
    engine: &ProjectEngine,
    project_id: &str,
    task_id: &str,
    opts: DispatchTaskOptions,
) -> Result<DispatchTaskOutcome, String> {
    let runtime = engine
        .runtime
        .as_ref()
        .ok_or_else(|| "项目引擎未挂载智能体运行时".to_owned())?
        .clone();

    let snap = engine.store.get_snapshot(project_id, true)?;
    let detail = engine.store.get_task_detail(task_id)?;
    if detail.task.project_id != project_id {
        return Err("任务不属于当前项目".to_owned());
    }

    let agent_id = opts
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let o = snap.project.owner_agent_id.trim();
            if o.is_empty() {
                None
            } else {
                Some(o)
            }
        })
        .or_else(|| {
            let l = detail.task.linked_agent_id.trim();
            if l.is_empty() {
                None
            } else {
                Some(l)
            }
        })
        .ok_or_else(|| "该项目尚未绑定负责人，请先创建项目负责人或选择智能体".to_owned())?
        .to_owned();

    let agent = runtime
        .agents()
        .get(&agent_id)
        .map_err(|e| format!("智能体 '{agent_id}' 不存在: {e}"))?;

    let existing_sid = detail.task.linked_session_id.trim();
    let can_reuse = !opts.force_new_window
        && !existing_sid.is_empty()
        && detail.task.linked_agent_id.trim() == agent_id
        && runtime
            .sessions()
            .list(&agent_id)
            .ok()
            .is_some_and(|list| list.iter().any(|s| s.id == existing_sid));

    let (session_id, reused_session) = if can_reuse {
        (existing_sid.to_owned(), true)
    } else {
        let wt_repo = if opts.worktree {
            Some(resolve_worktree_repo_path(
                engine,
                &snap.project,
                opts.worktree_repo.as_deref(),
            )?)
        } else {
            resolve_project_root_path(engine, &snap.project.id)
                .ok()
                .map(|(root, _)| root)
                .filter(|p| p.is_dir())
        };
        let win_title = format!("任务 · {}", detail.task.title.trim());
        let (sess, _) = runtime
            .create_chat_session_in_repo(
                &agent_id,
                Some(&win_title),
                opts.worktree,
                wt_repo.as_deref(),
            )
            .await
            .map_err(|e| format!("创建任务专属窗口失败: {e}"))?;
        (sess.id, false)
    };

    let next_owner = if detail.task.owner.trim().is_empty() {
        Some(agent.display_name().to_owned())
    } else {
        None
    };
    // 注（#72 裁决·内部调用方）：本调用仅设 owner/linked 字段，不触碰
    // workflow_status，不会撞写侧降级闸门。**新增内部降级调用（update→
    // open/backlog/blocked）须显式传 allow_demote，否则会静默撞闸门。**
    let _ = engine.store.update_task(
        task_id,
        UpdateTaskInput {
            owner: next_owner,
            linked_agent_id: Some(agent_id.clone()),
            linked_session_id: Some(session_id.clone()),
            ..Default::default()
        },
    )?;

    let mut started = false;
    if opts.auto_start {
        let subtasks_text = if detail.subtasks.is_empty() {
            String::new()
        } else {
            let lines: Vec<String> = detail
                .subtasks
                .iter()
                .map(|s| {
                    format!(
                        "- [{}] {} (`{}`)",
                        if s.completed { "x" } else { " " },
                        s.title,
                        s.id
                    )
                })
                .collect();
            format!("\n\n### 已有子任务\n{}", lines.join("\n"))
        };
        let extra = opts
            .extra_instruction
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("\n\n### 补充要求\n{s}"))
            .unwrap_or_default();
        let prompt = format!(
            "请在这个独立窗口负责推进项目「{pname}」（`project_id: {pid}`）的任务：\n\n- **任务 ID**：`{tid}`\n- **标题**：{title}\n- **优先级**：{prio}\n- **截止日期**：{due}\n- **项目目录**：`{ws}`（注意：当前窗口 cwd 已直接位于项目根目录或隔离 Worktree 根目录，所有文件读写与命令请直接使用项目内相对路径，切勿重复拼接 `{ws}/`）\n\n### 任务说明\n{desc}{subtasks}{extra}\n\n执行过程中请通过 `project_task` 实时更新任务状态/进度、补充关键评论，并在完成后标记任务完成。",
            pname = snap.project.name,
            pid = snap.project.id,
            tid = detail.task.id,
            title = detail.task.title,
            prio = detail.task.priority,
            due = if detail.task.due_date.trim().is_empty() {
                "未设"
            } else {
                detail.task.due_date.trim()
            },
            ws = snap.project.workspace_dir,
            desc = if detail.task.description.trim().is_empty() {
                "（无详细说明，请结合项目上下文与目标自主梳理）"
            } else {
                detail.task.description.trim()
            },
            subtasks = subtasks_text,
            extra = extra,
        );
        let req = TurnRequest {
            agent_id: agent_id.clone(),
            session_id: session_id.clone(),
            message: prompt,
            images: Vec::new(),
            model_override: None,
        };
        let run_agent_id = agent_id.clone();
        let run_sid = session_id.clone();
        tokio::spawn(async move {
            if let Err(err) = runtime.run_turn(req, None).await {
                tracing::warn!(
                    agent_id = %run_agent_id,
                    session_id = %run_sid,
                    error = %err,
                    "dispatched project task turn failed"
                );
            }
        });
        started = true;
    }

    Ok(DispatchTaskOutcome {
        project_id: project_id.to_owned(),
        task_id: task_id.to_owned(),
        agent_id,
        agent_name: agent.display_name().to_owned(),
        session_id,
        reused_session,
        started,
    })
}
