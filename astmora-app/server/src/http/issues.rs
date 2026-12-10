use std::path::{Path, PathBuf};

use astmora_core::{
    domain::{AgentConfig, SessionStatus},
    runtime::{Runtime, TurnRequest},
};
use axum::{extract::Extension, Json};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    issues::{
        autonomy::{autonomy_status_json, IssueAutonomyCoordinator},
        is_active_status,
    },
    projects::{ProjectStore, ProjectTask},
};

const MAX_RECENT_TASK_EVENTS_FOR_WAKEUP: usize = 10;

fn normalize_project_slug(raw: &str) -> String {
    raw.trim()
        .trim_end_matches(['/', '\\'])
        .strip_prefix("projects/")
        .unwrap_or_else(|| raw.trim().trim_end_matches(['/', '\\']))
        .trim()
        .to_ascii_lowercase()
}

pub fn resolve_project_owner_agent(runtime: &Runtime, project: &str) -> String {
    let slug = normalize_project_slug(project);
    if slug.is_empty() {
        return String::new();
    }
    let Ok(agents) = runtime.agents().list() else {
        return String::new();
    };
    for agent in &agents {
        if agent.effective_category() == "engineering"
            && agent
                .owned_projects
                .iter()
                .any(|p| normalize_project_slug(p) == slug)
        {
            return agent.id.clone();
        }
    }
    for agent in &agents {
        if agent
            .owned_projects
            .iter()
            .any(|p| normalize_project_slug(p) == slug)
        {
            return agent.id.clone();
        }
    }
    String::new()
}

pub fn resolve_product_reviewer_agent(runtime: &Runtime, source: &str) -> String {
    resolve_project_reviewer_agent(runtime, source, "")
}

/// Project-scoped reviewer resolution: prefers a `product` agent explicitly bound to `project`
/// via `owned_projects`, falling back to a global unbound `product` agent only when `project`
/// is empty or the reviewer is not scoped to a different project.
pub fn resolve_project_reviewer_agent(runtime: &Runtime, source: &str, project: &str) -> String {
    let target_slug = normalize_project_slug(project);
    let matches_project = |agent: &astmora_core::domain::AgentConfig| {
        if target_slug.is_empty() {
            return true;
        }
        if agent.owned_projects.is_empty() {
            return true;
        }
        agent
            .owned_projects
            .iter()
            .any(|p| normalize_project_slug(p) == target_slug)
    };

    let src = source.trim();
    if !src.is_empty() {
        if let Ok(agent) = runtime.agents().get(src) {
            if agent.effective_category() == "product" && matches_project(&agent) {
                return agent.id;
            }
        }
    }
    if let Ok(agents) = runtime.agents().list() {
        if !target_slug.is_empty() {
            if let Some(bound) = agents.iter().find(|a| {
                a.effective_category() == "product"
                    && a.owned_projects
                        .iter()
                        .any(|p| normalize_project_slug(p) == target_slug)
            }) {
                return bound.id.clone();
            }
        }
        if let Some(global) = agents.into_iter().find(|a| {
            a.effective_category() == "product"
                && (target_slug.is_empty() || a.owned_projects.is_empty())
        }) {
            return global.id;
        }
    }
    String::new()
}

fn resolve_agent_workspace_dir(workspace_root: &Path, agent: &AgentConfig) -> PathBuf {
    if let Some(ref ws) = agent.workspace {
        let trimmed = ws.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_absolute() {
                return p;
            }
            return workspace_root.join(trimmed);
        }
    }
    workspace_root.to_path_buf()
}

pub(crate) fn is_synthetic_probe_title(title: &str) -> bool {
    let t = title.trim();
    const PREFIXES: &[&str] = &[
        "[验证",
        "[复测",
        "[UI复测",
        "[体验走查]",
        "[probe",
        "[smoke",
        "[test",
    ];
    if PREFIXES.iter().any(|p| t.starts_with(p)) {
        return true;
    }
    t.contains("验收夹具")
        || t.contains("复测夹具")
        || (t.starts_with("[#") && t.contains("夹具"))
        || is_bare_probe_slug(t)
        || is_verification_sample_title(t)
}

/// 工单 #69 · 体验官复测验证样本单识别（P46 模式，第 4 轮竞态实证）。
///
/// 体验官在真实浏览器复测时通过真实链路（看板新建任务→勾选转单）创建的验证
/// 样本，命名形如 `P46勾选转单复测390 p46r390-1796604085`：`P<母单号>` 开头
/// + 中文场景词（含「复测」/「回归」）+ 视口（1440/390）+ 尾随 `p46r390-<epoch>`
/// 样式 slug。这类工单是验收产物而非真实需求，历史上 4 批（#59-#65、#66-#68）
/// 均由体验官复测后统一归档清理；若进入自治派发队列，会与清理动作竞速形成
/// 竞态回退。判据从严：必须同时满足「P\d+ 前缀 + 复测/回归关键词 + 尾部
/// epoch 编号 token」，普通「复测 XXX」需求标题不受影响。
fn is_verification_sample_title(title: &str) -> bool {
    let t = title.trim();
    if !t.starts_with('P') {
        return false;
    }
    // 首个空白前的 token 必须形如 `P<digits>` + 中文场景描述（含复测/回归）。
    let Some((head, rest)) = t.split_once(char::is_whitespace) else {
        return false;
    };
    let digits: String = head
        .chars()
        .skip(1)
        .filter(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() || head.chars().count() <= digits.len() + 1 {
        return false;
    }
    if !head.contains("复测") && !head.contains("回归") {
        return false;
    }
    // 尾随 token 必须是 `p<digits>r<digits>-<epoch>` 形状的样本 slug（≥10 位
    // epoch 秒），自然语言尾巴不会命中。
    let Some(last) = rest.split_whitespace().last() else {
        return false;
    };
    let Some((prefix, epoch)) = last.rsplit_once('-') else {
        return false;
    };
    let is_pnr_shape = prefix.len() >= 4
        && prefix.starts_with('p')
        && prefix[1..]
            .chars()
            .all(|c| c.is_ascii_digit() || c == 'r' || c == 'x');
    is_pnr_shape && epoch.len() >= 10 && epoch.chars().all(|c| c.is_ascii_digit())
}

/// 用户投放的闭环形状探针也可能不带方括号前缀，直接以裸 kebab-case 出现
/// （如 `probe-shape-test`）。这类标题须与 `[probe`/`[smoke`/`[test` 前缀走同一
/// 挡板：不唤醒 Agent、不计入正式工单配额，但状态流转照常记录与展示。
/// 仅匹配「首个 token 即 probe/smoke/test 开头 + 其后 token 均为短 slug 片段」
/// 的纯探测命名，避免误伤以 probe/smoke 开头的真实需求标题（后者通常为完整
/// 自然语句，含空格与中文，长度也远大于 slug 形状）。
fn is_bare_probe_slug(title: &str) -> bool {
    let t = title.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return false;
    }
    let mut tokens = t.split('-');
    let Some(first) = tokens.next() else {
        return false;
    };
    let first = first.trim_start_matches('[');
    let looks_like_probe = matches!(first, "probe" | "probes")
        || first.starts_with("probe")
            && first.len() > "probe".len()
            && first.as_bytes()["probe".len()].is_ascii_alphanumeric();
    if !looks_like_probe {
        return false;
    }
    // 剩余片段必须是短 slug（长度受限、仅允许字母数字与少量连接符），排除
    // 自然语言或长描述误入；没有后续片段时仅放行单词 probe/probes——
    // 这类标题本身不承载任何可实现的语义，视为探针。
    let mut rest = tokens.next();
    if rest.is_none() {
        return first == "probe" || first == "probes";
    }
    while let Some(tok) = rest {
        if tok.is_empty() || tok.len() > 24 {
            return false;
        }
        if !tok
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '[' | ']'))
        {
            return false;
        }
        rest = tokens.next();
    }
    true
}

/// #7：任务唤醒被跳过时的结构化原因。
///
/// 目的：把过去「返回 `None` + 一句笼统报错（甚至误导性的 invalid handler）」的黑盒，
/// 变成可诊断、可执行的结构化原因，供中枢 / 看板 / 日志直接消费。
///
/// **重要：本枚举只增加可观测性，绝不放宽任何判定条件**
/// （尤其 prod + engineering 必须存在 workspace/.git 的闸门；是否放宽属策略变更，需主人拍板）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeupSkipReason {
    /// prod 主机上 engineering agent 的 workspace 缺少 `.git`。
    ProdNoGitRepo,
    /// 通用熔断（保留位，供上层策略扩展）。
    CircuitBreaker,
    /// 任务快照已过期（非 active 状态）。
    StaleStatus,
    /// 合成探针任务（probe-*），按设计不派发。
    SyntheticProbe,
    /// 运行时正在排空。
    Draining,
    /// 运行时处于影子模式。
    ShadowMode,
    /// 触发者本身就是 handler，避免自唤醒。
    ActorIsHandler,
    /// handler 为空或在 agent 注册表中不存在。
    AgentMissing,
    /// 1 小时内任务事件数超过上限（bounce 熔断）。
    BounceBreaker,
    /// 同一任务已有派发流程在进行（spawning guard 占用）。
    AlreadySpawning,
    /// 无法解析 / 创建 handler 会话。
    SessionResolveFailed,
    /// handler 会话当前活跃，本轮不重复派发。
    SessionActive,
}

impl WakeupSkipReason {
    /// 稳定的机器可读代码（写入 `outcome.skipped_lanes` 与日志）。
    pub fn code(&self) -> &'static str {
        match self {
            Self::ProdNoGitRepo => "prod_no_git_repo",
            Self::CircuitBreaker => "circuit_breaker",
            Self::StaleStatus => "stale_status",
            Self::SyntheticProbe => "synthetic_probe",
            Self::Draining => "draining",
            Self::ShadowMode => "shadow_mode",
            Self::ActorIsHandler => "actor_is_handler",
            Self::AgentMissing => "agent_missing",
            Self::BounceBreaker => "bounce_breaker",
            Self::AlreadySpawning => "already_spawning",
            Self::SessionResolveFailed => "session_resolve_failed",
            Self::SessionActive => "session_active",
        }
    }

    /// 中文可执行建议：说明「为什么没派发」以及「下一步该做什么」。
    pub fn advice(&self) -> &'static str {
        match self {
            Self::ProdNoGitRepo => "本机为 prod 且 handler 属 engineering，但其 workspace 目录缺少 .git；请在该主机为该 agent 克隆/挂载源码仓，或把任务交由 Dev/Center Host 承接（不要绕过闸门）",
            Self::CircuitBreaker => "已触发通用熔断；请等待冷却窗口结束后由 reconcile 自动重试",
            Self::StaleStatus => "任务快照已过期（非 active 状态或已关闭）；无需派发，刷新任务列表后重试",
            Self::SyntheticProbe => "标题形如 probe-* 的合成探针任务，按设计不派发",
            Self::Draining => "运行时正在排空（draining），本轮不派发；排空结束后由 reconcile 自动补派",
            Self::ShadowMode => "运行时处于 shadow 影子模式（只观测不执行）；如需真实派发请先关闭 shadow 模式",
            Self::ActorIsHandler => "触发者与 handler 是同一个 agent，避免自唤醒；请改由中枢或其他 agent 触发",
            Self::AgentMissing => "handler 为空或在运行时 agent 注册表中不存在；请核对工单 handler 字段并确认该 agent 已注册启用",
            Self::BounceBreaker => "1 小时内该任务事件数超过上限（bounce 熔断）；请停止来回流转/重复更新，冷却后自动恢复",
            Self::AlreadySpawning => "该任务已有派发流程在进行（spawning guard 占用）；等待其结束后自动重试",
            Self::SessionResolveFailed => "无法解析或创建 handler 会话；请检查会话存储/数据库状态后重试",
            Self::SessionActive => "handler 会话当前活跃，本轮不重复派发；等待当前会话结束后自动恢复",
        }
    }
}

impl std::fmt::Display for WakeupSkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// 结构化判定：唤醒 handler 的全部前置条件。
///
/// 与旧 `should_wake_handler_for_task` **判定逻辑与顺序完全一致**，只是把每个
/// `None` 换成对应的 [`WakeupSkipReason`]，用于可观测性。
pub fn evaluate_wake_handler_for_task(
    runtime: &Runtime,
    workspace_root: &Path,
    store: &ProjectStore,
    task: &ProjectTask,
    actor: &str,
) -> Result<AgentConfig, WakeupSkipReason> {
    if !is_active_status(&task.workflow_status) {
        return Err(WakeupSkipReason::StaleStatus);
    }
    if is_synthetic_probe_title(&task.title) {
        return Err(WakeupSkipReason::SyntheticProbe);
    }
    if runtime.is_draining() {
        return Err(WakeupSkipReason::Draining);
    }
    if runtime.is_shadow_mode() {
        return Err(WakeupSkipReason::ShadowMode);
    }
    let handler = task.handler.trim();
    if handler.is_empty() {
        return Err(WakeupSkipReason::AgentMissing);
    }
    if actor.trim() == handler {
        return Err(WakeupSkipReason::ActorIsHandler);
    }
    let Ok(agent) = runtime.agents().get(handler) else {
        return Err(WakeupSkipReason::AgentMissing);
    };
    if std::env::var("ASTMORA_ENV")
        .unwrap_or_default()
        .eq_ignore_ascii_case("prod")
        && agent.effective_category() == "engineering"
    {
        let ws_dir = resolve_agent_workspace_dir(workspace_root, &agent);
        if !ws_dir.join(".git").exists() {
            tracing::info!(
                task_seq = task.seq,
                handler = %handler,
                workspace = %ws_dir.display(),
                reason = WakeupSkipReason::ProdNoGitRepo.code(),
                "skipping engineering task wakeup on prod host without local git repo"
            );
            return Err(WakeupSkipReason::ProdNoGitRepo);
        }
    }
    if store.count_recent_task_events(task.seq, 3600).unwrap_or(0)
        > MAX_RECENT_TASK_EVENTS_FOR_WAKEUP
    {
        tracing::warn!(
            task_seq = task.seq,
            handler = %handler,
            reason = WakeupSkipReason::BounceBreaker.code(),
            "task handoff bounce circuit breaker tripped (>10 events/hour)"
        );
        return Err(WakeupSkipReason::BounceBreaker);
    }
    Ok(agent)
}

/// 兼容旧签名：仅在需要「是否唤醒」布尔语义时使用。
pub fn should_wake_handler_for_task(
    runtime: &Runtime,
    workspace_root: &Path,
    store: &ProjectStore,
    task: &ProjectTask,
    actor: &str,
) -> Option<AgentConfig> {
    evaluate_wake_handler_for_task(runtime, workspace_root, store, task, actor).ok()
}

pub(crate) fn build_task_handoff_prompt(
    runtime: &Runtime,
    agent: &AgentConfig,
    task: &ProjectTask,
) -> String {
    let seq = task.seq;
    let project_label = if !task.project_slug.trim().is_empty() {
        task.project_slug.as_str()
    } else if !task.project_name.trim().is_empty() {
        task.project_name.as_str()
    } else {
        "未归属"
    };
    let note_block = if task.note.trim().is_empty() {
        String::new()
    } else {
        format!("\n### 最新流转备注\n{}\n", task.note.trim())
    };
    if agent.effective_category() == "product" {
        let owner_fallback = {
            let owner = resolve_project_owner_agent(runtime, &task.project_slug);
            if !owner.is_empty() {
                owner
            } else if !task.source.trim().is_empty() && task.source.trim() != agent.id {
                task.source.trim().to_owned()
            } else {
                "项目负责人".to_owned()
            }
        };
        format!(
            "[项目任务复测验收通知 · #{seq}]\n\
             任务 `#{seq}`（`{task_id}`）已指派给你进行**真实复测验收**：\n\
             - 标题：{title}\n\
             - 类型：{kind} · 当前状态：{status} · 项目：{project}\n\
             - 提报来源：{source}\n\
             {note_block}\n\
             ### 原始任务详情\n\
             {detail}\n\n\
             ### 复测闭环要求\n\
             1. 请先核对研发备注与实际运行环境（页面/接口/桌面或移动端/自动化测试），**绝不未验证直接关单**。\n\
             2. **复测通过**：调用内置工具 `project_task(action=\"relate\", task_id=\"#{seq}\", relate_action=\"done\", note=\"[复测通过] <实测证据>\")` 收口完成（若源自群聊或上游需求，同步回复群内用户）。\n\
             3. **复测未通过**：调用 `project_task(action=\"update\", task_id=\"#{seq}\", workflow_status=\"handling\", handler=\"{owner}\", note=\"[复测打回] <复现现象与缺失项>\")` 自动打回给 `{owner}` 继续修复。",
            seq = seq,
            task_id = task.id,
            title = task.title,
            kind = task.kind,
            status = task.workflow_status,
            project = project_label,
            source = task.source,
            detail = task.description,
            owner = owner_fallback,
        )
    } else {
        let reviewer = resolve_project_reviewer_agent(runtime, &task.source, &task.project_slug);
        let handoff_step = if reviewer.is_empty() {
            format!(
                "完成后调用内置工具 `project_task(action=\"relate\", task_id=\"#{seq}\", relate_action=\"done\", note=\"[已完成] <改动与测试验证摘要>\")`。",
                seq = seq,
            )
        } else {
            format!(
                "完成实现并通过测试/部署验证后，调用内置工具将任务转交产品体验官复测：\n\
                 `project_task(action=\"update\", task_id=\"#{seq}\", workflow_status=\"review\", handler=\"{reviewer}\", progress=100, note=\"[待复测] <根因、改动文件、测试与部署验证结果>\")`（系统会自动唤醒 `{reviewer}` 复测关单）。",
                seq = seq,
                reviewer = reviewer,
            )
        };
        format!(
            "[项目任务承接通知 · #{seq}]\n\
             任务 `#{seq}`（`{task_id}`）已指派给你负责实现与修复：\n\
             - 标题：{title}\n\
             - 类型：{kind} · 当前状态：{status} · 项目：{project}\n\
             - 提报来源：{source}\n\
             {note_block}\n\
             ### 任务详情\n\
             {detail}\n\n\
             ### 研发闭环要求\n\
             1. 先调用 `project_task(action=\"get\", task_id=\"#{seq}\")` 核对任务当前实时状态与事件流（若任务已被归档/收口或属复测验证样本，请勿回退状态，直接说明即可）；确认仍需处理后执行 `project_task(action=\"update\", task_id=\"#{seq}\", workflow_status=\"handling\", note=\"已接单排查实现\")`（若已是 handling 且负责人为你可跳过重复标记）。\n\
             2. 在项目源码工作区定位根因、完成高质量代码实现并补充/运行对应自动化测试（若涉及 Astmora 平台改动，按规范在 Dev 完成构建与门禁验证）。\n\
             3. {handoff_step}",
            seq = seq,
            task_id = task.id,
            title = task.title,
            kind = task.kind,
            status = task.workflow_status,
            project = project_label,
            source = task.source,
            detail = task.description,
        )
    }
}

pub fn spawn_task_handoff_if_needed(
    runtime: &Runtime,
    workspace_root: &Path,
    store: &ProjectStore,
    task: &ProjectTask,
    actor: &str,
) {
    if task.seq > 0 {
        match store.get_task_with_events(&task.id) {
            Ok(Some((fresh, _events))) => {
                if !is_active_status(&fresh.workflow_status) {
                    tracing::info!(
                        task_seq = task.seq,
                        snapshot_status = %task.workflow_status,
                        fresh_status = %fresh.workflow_status,
                        "dispatch_skipped_stale: task closed after snapshot, skip handoff wake-up"
                    );
                    return;
                }
            }
            Ok(None) => {
                tracing::warn!(
                    task_seq = task.seq,
                    "dispatch_skipped_stale: task missing from store, skip handoff wake-up"
                );
                return;
            }
            Err(err) => {
                tracing::warn!(
                    task_seq = task.seq,
                    error = %err,
                    "handoff precheck failed, skip wake-up for safety"
                );
                return;
            }
        }
    }
    let Some(agent) = should_wake_handler_for_task(runtime, workspace_root, store, task, actor)
    else {
        return;
    };
    let prompt = build_task_handoff_prompt(runtime, &agent, task);
    let rt = runtime.clone();
    let handler_id = agent.id.clone();
    let task_seq = task.seq;
    let full_goal = crate::issues::autonomy::format_issue_session_goal(task);

    tokio::spawn(async move {
        let existing_sid = rt.sessions().list(&handler_id).ok().and_then(|list| {
            list.into_iter()
                .find(|s| {
                    s.status != SessionStatus::Closed
                        && s.status != SessionStatus::Retired
                        && s.goal
                            .as_deref()
                            .and_then(crate::issues::autonomy::parse_issue_id_from_goal)
                            == Some(task_seq)
                })
                .map(|s| s.id)
        });

        let sid = match existing_sid {
            Some(id) => id,
            None => match rt.create_chat_session(&handler_id, Some(&full_goal)).await {
                Ok(sess) => sess.id,
                Err(err) => {
                    tracing::warn!(
                        task_seq,
                        handler = %handler_id,
                        error = %err,
                        "failed to create task handoff session"
                    );
                    return;
                }
            },
        };

        if rt.is_session_active(&handler_id, &sid) {
            tracing::info!(
                task_seq,
                handler = %handler_id,
                session_id = %sid,
                "skipping task wakeup because target task session is already active"
            );
            return;
        }

        let req = TurnRequest {
            agent_id: handler_id.clone(),
            session_id: sid.clone(),
            message: prompt,
            images: Vec::new(),
            model_override: None,
        };
        if let Err(err) = rt.run_turn(req, None).await {
            tracing::warn!(
                task_seq,
                handler = %handler_id,
                session_id = %sid,
                error = %err,
                "task handoff turn failed"
            );
        }
    });
}

#[derive(Debug, Default, Deserialize)]
pub struct PulseAutonomyBody {
    #[serde(default)]
    pub force_plan: bool,
}

pub async fn get_autonomy_status(
    Extension(autonomy): Extension<IssueAutonomyCoordinator>,
) -> Json<Value> {
    Json(autonomy_status_json(&autonomy))
}

pub async fn pulse_autonomy(
    Extension(autonomy): Extension<IssueAutonomyCoordinator>,
    body: Option<Json<PulseAutonomyBody>>,
) -> Json<Value> {
    let force_plan = body.map(|b| b.0.force_plan).unwrap_or(false);
    let outcome = autonomy.reconcile(force_plan).await;
    Json(json!({
        "ok": true,
        "outcome": outcome,
        "autonomy": autonomy.snapshot(),
    }))
}

#[cfg(test)]
mod tests {
    // #72 纪律：新增内部降级调用（handling/review/reviewing → open/backlog/blocked）
    // 须显式传 `allow_demote: true`，否则会静默撞上写侧活跃态降级复核闸门
    //（被拒并记 update_skipped_stale 审计事件）。本文件不改行为。
    use super::*;
    use astmora_core::{
        capability::CapabilityRegistry,
        domain::{
            AgentConfig, AgentStore, ArchiveStore, CollabStore, DataPaths, HubTaskStore,
            ScheduleStore, SessionStore,
        },
        llm::{AcpRuntime, ApiLlmClient, LlmHub, LlmStore},
        memory::MemoryStore,
        runtime::{CompactPolicy, Runtime},
    };
    use std::sync::Arc;
    use tempfile::tempdir;

    fn test_runtime(dir: &Path) -> Runtime {
        let paths = DataPaths::from_data_dir(dir.join("data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let schedules = ScheduleStore::open(&paths.db_path()).unwrap();
        let collab = CollabStore::open(&paths.db_path()).unwrap();
        let caps = CapabilityRegistry::discover(&dir.join("ws"));
        let llm = LlmHub::new(
            Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
            AcpRuntime::default(),
        );
        Runtime::from_llm_hub(
            &llm,
            agents,
            sessions,
            archive,
            memory,
            tasks,
            schedules,
            collab,
            caps,
            CompactPolicy::default(),
            dir.join("ws"),
        )
    }

    #[tokio::test]
    async fn resolves_project_owner_and_product_reviewer_and_guards_handoff() {
        let tmp = tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("ws/projects/astmora/.git")).unwrap();
        let rt = test_runtime(tmp.path());

        let mut owner = AgentConfig::default_hub();
        owner.id = "proj-astmora".to_owned();
        owner.name = "Astmora Owner".to_owned();
        owner.is_hub = false;
        owner.category = "engineering".to_owned();
        owner.workspace = Some("projects/astmora".to_owned());
        owner.owned_projects = vec!["astmora".to_owned()];
        rt.agents().create(owner).unwrap();

        let mut ux = AgentConfig::default_hub();
        ux.id = "product-experience-officer".to_owned();
        ux.name = "UX Officer".to_owned();
        ux.is_hub = false;
        ux.category = "product".to_owned();
        ux.workspace = Some("projects/astmora".to_owned());
        rt.agents().create(ux).unwrap();

        assert_eq!(
            resolve_project_owner_agent(&rt, "projects/astmora"),
            "proj-astmora"
        );
        assert_eq!(
            resolve_product_reviewer_agent(&rt, "user"),
            "product-experience-officer"
        );

        let store = ProjectStore::in_memory().unwrap();
        let created = store
            .create_task_global(crate::projects::CreateGlobalTaskInput {
                kind: "requirement".to_owned(),
                title: "群聊搜索".to_owned(),
                description: "需要支持关键词检索".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(created.kind, "requirement");

        // 1. UX creates open task -> wakes proj-astmora
        let wake1 = should_wake_handler_for_task(
            &rt,
            &tmp.path().join("ws"),
            &store,
            &created,
            "product-experience-officer",
        );
        assert_eq!(wake1.map(|a| a.id), Some("proj-astmora".to_owned()));

        // 2. Self-update by handler does NOT self-wake
        assert!(should_wake_handler_for_task(
            &rt,
            &tmp.path().join("ws"),
            &store,
            &created,
            "proj-astmora",
        )
        .is_none());

        // 3. Reassign to UX for retest -> wakes product-experience-officer
        let for_retest = store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    handler: Some("product-experience-officer".to_owned()),
                    note: Some("[待复测] 已修复".to_owned()),
                    actor: Some("proj-astmora".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        let wake2 = should_wake_handler_for_task(
            &rt,
            &tmp.path().join("ws"),
            &store,
            &for_retest,
            "proj-astmora",
        );
        assert_eq!(
            wake2.map(|a| a.id),
            Some("product-experience-officer".to_owned())
        );

        // 4. Relate fixed/close -> transitions to `done` and never wakes
        let closed = store
            .relate_task(&created.id, "fixed", None, Some("复测通过"), None)
            .unwrap()
            .unwrap();
        assert_eq!(closed.workflow_status, "done");
        assert!(should_wake_handler_for_task(
            &rt,
            &tmp.path().join("ws"),
            &store,
            &closed,
            "product-experience-officer",
        )
        .is_none());
    }

    #[tokio::test]
    async fn handoff_spawn_skips_stale_archived_task_snapshots() {
        let tmp = tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("ws/projects/astmora/.git")).unwrap();
        let rt = test_runtime(tmp.path());

        let mut owner = AgentConfig::default_hub();
        owner.id = "proj-astmora".to_owned();
        owner.name = "Astmora Owner".to_owned();
        owner.is_hub = false;
        owner.category = "engineering".to_owned();
        owner.workspace = Some("projects/astmora".to_owned());
        owner.owned_projects = vec!["astmora".to_owned()];
        rt.agents().create(owner).unwrap();

        let store = ProjectStore::in_memory().unwrap();
        let created = store
            .create_task_global(crate::projects::CreateGlobalTaskInput {
                kind: "feature".to_owned(),
                title: "归档后竞态样本".to_owned(),
                description: "复现直呼 handoff 与归档清理的竞速".to_owned(),
                project: "astmora".to_owned(),
                source: "board:task_test".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();

        let stale = created.clone();
        store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("dismissed".to_owned()),
                    actor: Some("product-experience-officer".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            store
                .get_task_detail(&created.id)
                .unwrap()
                .task
                .workflow_status,
            "dismissed"
        );

        spawn_task_handoff_if_needed(
            &rt,
            &tmp.path().join("ws"),
            &store,
            &stale,
            "board:task_test",
        );
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(
            rt.sessions()
                .list("proj-astmora")
                .unwrap()
                .into_iter()
                .all(|s| s
                    .goal
                    .as_deref()
                    .and_then(crate::issues::autonomy::parse_issue_id_from_goal)
                    != Some(created.seq)),
            "no task window may be created for an archived task via direct handoff"
        );

        let live = store
            .create_task_global(crate::projects::CreateGlobalTaskInput {
                kind: "feature".to_owned(),
                title: "活跃任务回归样本".to_owned(),
                description: "活跃单不受闸门影响".to_owned(),
                project: "astmora".to_owned(),
                source: "board:task_test2".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        spawn_task_handoff_if_needed(
            &rt,
            &tmp.path().join("ws"),
            &store,
            &live,
            "board:task_test2",
        );
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            rt.sessions()
                .list("proj-astmora")
                .unwrap()
                .into_iter()
                .any(|s| s
                    .goal
                    .as_deref()
                    .and_then(crate::issues::autonomy::parse_issue_id_from_goal)
                    == Some(live.seq)),
            "fresh active task must still wake handler and create a window"
        );
    }

    #[test]
    fn synthetic_probe_titles_filter_fixtures_without_blocking_real_issues() {
        assert!(is_synthetic_probe_title("[验证] 浏览器探针"));
        assert!(is_synthetic_probe_title("[#15 验收夹具] 被挡条目"));
        assert!(is_synthetic_probe_title("复测夹具：占位条"));
        assert!(!is_synthetic_probe_title(
            "[M2-E3] 面板浏览器动作在 webview 未就绪时静默返回 ok:true"
        ));
        assert!(!is_synthetic_probe_title("修复登录页按钮遮挡"));
    }

    #[test]
    fn bare_probe_slugs_are_filtered_but_natural_probe_titles_are_not() {
        // 用户裸 kebab-case 形状探针（工单 #43 实例）：不再逃逸唤醒挡板
        assert!(is_synthetic_probe_title("probe-shape-test"));
        assert!(is_synthetic_probe_title("probe"));
        assert!(is_synthetic_probe_title("probes-run"));
        assert!(is_synthetic_probe_title("[probe] closed-loop shape"));
        assert!(is_synthetic_probe_title("probe-router-shape.test"));
        // probe 开头的自然语句是真实需求/缺陷标题，不得误杀
        assert!(!is_synthetic_probe_title(
            "probe 阶段：反向联动缺口验证，看板任务完成后工单应在 ≤2s 内 done"
        ));
        assert!(!is_synthetic_probe_title(
            "probe before assigning default model"
        ));
        assert!(!is_synthetic_probe_title("Probe-Shape 复测探针样本归档"));
        assert!(!is_synthetic_probe_title(
            "[M2-E2] probe market sync 失败零反馈"
        ));
    }

    #[test]
    fn verification_sample_titles_are_filtered_but_real_retest_requests_are_not() {
        // 工单 #69 · 体验官复测验证样本（P<母单> + 复测/回归 + 视口 + p<n>r<v>-<epoch>）：
        // 历史实证 4 批（#59-#65、#66-#68）均为验收样本，须与探针走同一挡板，
        // 阻止其进入自治派发队列与人工清理竞速。
        assert!(is_synthetic_probe_title(
            "P46勾选转单复测390 p46r390-1796604085"
        ));
        assert!(is_synthetic_probe_title(
            "P46勾选转单复测1440 p46r1440-1796603900"
        ));
        assert!(is_synthetic_probe_title(
            "P46普通任务回归390 p46r390-1796604127"
        ));
        assert!(is_synthetic_probe_title(
            "P32普通任务回归390 p32x390-1796604127"
        ));
        // 真实复测/回归需求标题不得误杀：无 P 前缀、无 epoch 尾巴。
        assert!(!is_synthetic_probe_title(
            "复测 390 视口登录页回归：按钮仍不可点"
        ));
        assert!(!is_synthetic_probe_title(
            "P0 复测流程回归：勾选转单后工单状态不流转"
        ));
        assert!(!is_synthetic_probe_title(
            "P46 勾选转单在 390 视口存在布局回归，需要修复"
        ));
        assert!(!is_synthetic_probe_title("回归测试补充：转单幂等 409 分支"));
    }

    // ---------------- #7：结构化唤醒跳过原因（可观测性）单测 ----------------

    fn wake_test_agent(rt: &Runtime, id: &str, category: &str, workspace: Option<&str>) {
        let mut a = AgentConfig::default_hub();
        a.id = id.to_owned();
        a.name = id.to_owned();
        a.is_hub = false;
        a.category = category.to_owned();
        a.workspace = workspace.map(|w| w.to_owned());
        a.owned_projects = vec!["astmora".to_owned()];
        rt.agents().create(a).unwrap();
    }

    #[test]
    fn wakeup_skip_reason_codes_and_advice_are_stable() {
        let all = [
            WakeupSkipReason::ProdNoGitRepo,
            WakeupSkipReason::CircuitBreaker,
            WakeupSkipReason::StaleStatus,
            WakeupSkipReason::SyntheticProbe,
            WakeupSkipReason::Draining,
            WakeupSkipReason::ShadowMode,
            WakeupSkipReason::ActorIsHandler,
            WakeupSkipReason::AgentMissing,
            WakeupSkipReason::BounceBreaker,
            WakeupSkipReason::AlreadySpawning,
            WakeupSkipReason::SessionResolveFailed,
            WakeupSkipReason::SessionActive,
        ];
        for r in all {
            assert!(!r.code().is_empty());
            assert!(!r.advice().is_empty());
            assert_eq!(r.to_string(), r.code());
        }
        assert_eq!(WakeupSkipReason::ProdNoGitRepo.code(), "prod_no_git_repo");
        assert_eq!(WakeupSkipReason::BounceBreaker.code(), "bounce_breaker");
        assert_eq!(WakeupSkipReason::AlreadySpawning.code(), "already_spawning");
        assert_eq!(
            WakeupSkipReason::SessionResolveFailed.code(),
            "session_resolve_failed"
        );
        assert_eq!(WakeupSkipReason::SessionActive.code(), "session_active");
    }

    #[tokio::test]
    async fn evaluate_wake_reports_structured_reasons() {
        let tmp = tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("ws/projects/astmora/.git")).unwrap();
        let rt = test_runtime(tmp.path());
        wake_test_agent(&rt, "proj-astmora", "engineering", Some("projects/astmora"));

        let store = ProjectStore::in_memory().unwrap();
        let created = store
            .create_task_global(crate::projects::CreateGlobalTaskInput {
                kind: "feature".to_owned(),
                title: "结构化跳过原因样本".to_owned(),
                description: "#7 可观测性".to_owned(),
                project: "astmora".to_owned(),
                source: "board:task_test".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        let ws = tmp.path().join("ws");

        // 0) 正常路径仍返回 agent（判定逻辑未被放宽或改变）。
        assert!(evaluate_wake_handler_for_task(
            &rt,
            &ws,
            &store,
            &created,
            "product-experience-officer"
        )
        .is_ok());

        // 1) actor == handler → actor_is_handler
        assert_eq!(
            evaluate_wake_handler_for_task(&rt, &ws, &store, &created, "proj-astmora").err(),
            Some(WakeupSkipReason::ActorIsHandler)
        );

        // 2) handler 未注册 → agent_missing
        let mut ghost = created.clone();
        ghost.handler = "ghost-agent".to_owned();
        assert_eq!(
            evaluate_wake_handler_for_task(&rt, &ws, &store, &ghost, "intelligence-hub").err(),
            Some(WakeupSkipReason::AgentMissing)
        );

        // 3) 合成探针标题 → synthetic_probe
        let mut probe = created.clone();
        probe.title = "probe-abc123".to_owned();
        assert_eq!(
            evaluate_wake_handler_for_task(&rt, &ws, &store, &probe, "intelligence-hub").err(),
            Some(WakeupSkipReason::SyntheticProbe)
        );

        // 4) 非 active 状态 → stale_status
        let closed = store
            .relate_task(&created.id, "fixed", None, Some("复测通过"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            evaluate_wake_handler_for_task(&rt, &ws, &store, &closed, "intelligence-hub").err(),
            Some(WakeupSkipReason::StaleStatus)
        );
    }

    #[test]
    fn skipped_lane_is_serializable() {
        let lane = crate::issues::autonomy::SkippedLane {
            issue_id: 7,
            handler: "proj-astmora".to_owned(),
            reason: WakeupSkipReason::ProdNoGitRepo.code().to_owned(),
            advice: WakeupSkipReason::ProdNoGitRepo.advice().to_owned(),
        };
        let v = serde_json::to_value(&lane).unwrap();
        assert_eq!(v["reason"], "prod_no_git_repo");
        assert_eq!(v["issue_id"], 7);
    }
}
