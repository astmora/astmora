pub mod autonomy;

/// 仍在流转中的工作项状态；除此之外的状态归入已收口/归档桶。
pub const ACTIVE_STATUSES: [&str; 3] = ["open", "handling", "review"];

pub fn is_active_status(status: &str) -> bool {
    ACTIVE_STATUSES.contains(&status.trim().to_ascii_lowercase().as_str())
}

pub fn is_terminal_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "done" | "fixed" | "dismissed" | "duplicate"
    )
}

/// 归一化工作项种类，保留调用方所选语义。
pub fn normalize_kind(raw: &str) -> String {
    let token = raw.trim().to_ascii_lowercase();
    match token.as_str() {
        "" => "problem".to_owned(),
        "requirement" | "req" | "request" | "需求" => "requirement".to_owned(),
        "problem" | "issue" | "defect" | "问题" => "problem".to_owned(),
        "optimization" | "optimisation" | "improve" | "improvement" | "enhancement" | "ux"
        | "优化" => "optimization".to_owned(),
        "feature" | "task" | "功能" => "feature".to_owned(),
        "bug" | "缺陷" => "bug".to_owned(),
        other => sanitize_token(other),
    }
}

/// 归一化工作流状态：已知别名收敛到规范值，未知取值原样清洗保留。
pub fn normalize_status(raw: &str) -> Option<String> {
    let token = raw.trim().to_ascii_lowercase();
    if token.is_empty() {
        return None;
    }
    Some(
        match token.as_str() {
            "backlog" | "planned" | "plan" | "规划池" | "需求池" => "backlog",
            "open" | "reopen" | "reopened" | "todo" | "new" | "pending" | "待办" | "待分派" => {
                "open"
            }
            "handling" | "in_progress" | "in-progress" | "processing" | "wip" | "doing"
            | "开发中" | "进行中" | "执行中" => "handling",
            "review" | "in_review" | "in-review" | "verify" | "verifying" | "qa" | "待验收"
            | "待复测" | "测试验收" | "待回归" => "review",
            "done" | "closed" | "close" | "resolved" | "resolve" | "complete" | "completed"
            | "已上线" | "已完成" | "已关闭" => "done",
            "dismissed" | "dismiss" | "wontfix" | "won't_fix" | "invalid" | "dropped"
            | "archived" => "dismissed",
            "duplicate" | "duplicated" | "dup" => "duplicate",
            "blocked" | "block" => "blocked",
            "fixed" => "fixed",
            other => return Some(sanitize_token(other)),
        }
        .to_owned(),
    )
}

fn sanitize_token(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "other".to_owned()
    } else {
        cleaned
    }
}

/// 种类归组：与 Web 端 `kindGroup` 一致，保证 `problem` 同时命中存量 `bug`，
/// `requirement` 同时命中存量 `feature`。
pub fn kind_group(kind: &str) -> &'static str {
    match normalize_kind(kind).as_str() {
        "requirement" | "feature" => "requirement",
        "problem" | "bug" => "problem",
        "optimization" => "optimization",
        _ => "other",
    }
}

/// 将标准工作流状态映射到看板列的 `workflow_stage`。
pub fn workflow_stage_for_status(status: &str) -> &'static str {
    match normalize_status(status).as_deref() {
        Some("backlog") => "backlog",
        Some("open" | "blocked") => "open",
        Some("handling") => "handling",
        Some("review") => "review",
        Some("done" | "fixed" | "dismissed" | "duplicate") => "done",
        _ => "open",
    }
}

/// 根据看板分栏名称推断默认的 `workflow_stage`。
pub fn infer_workflow_stage_from_list_name(name: &str) -> &'static str {
    let lower = name.trim().to_ascii_lowercase();
    if lower.contains("需求池")
        || lower.contains("规划")
        || lower.contains("backlog")
        || lower.contains("选题")
        || lower.contains("调研")
        || lower.contains("立项")
    {
        return "backlog";
    }
    if lower.contains("验收")
        || lower.contains("复测")
        || lower.contains("回归")
        || lower.contains("审核")
        || lower.contains("review")
        || lower.contains("uat")
    {
        return "review";
    }
    if lower.contains("开发")
        || lower.contains("进行")
        || lower.contains("修复")
        || lower.contains("制作")
        || lower.contains("实施")
        || lower.contains("处理")
        || lower.contains("doing")
        || lower.contains("progress")
    {
        return "handling";
    }
    if lower.contains("上线")
        || lower.contains("完成")
        || lower.contains("关闭")
        || lower.contains("发布")
        || lower.contains("复盘")
        || lower.contains("移交")
        || lower.contains("done")
        || lower.contains("closed")
    {
        return "done";
    }
    "open"
}

const KIND_GROUP_MEMBERS: [(&str, &[&str]); 3] = [
    ("requirement", &["requirement", "feature"]),
    ("problem", &["problem", "bug"]),
    ("optimization", &["optimization"]),
];

fn known_kinds() -> Vec<String> {
    KIND_GROUP_MEMBERS
        .iter()
        .flat_map(|(_, members)| members.iter().map(|m| (*m).to_owned()))
        .collect()
}

/// 种类过滤子句：支持精确值、别名、逗号分隔多值，以及聚合桶 `problem`/`requirement`/`optimization`/`other`。
pub fn kind_clause(raw: Option<&str>, col: &str) -> Option<(String, Vec<String>)> {
    let raw = raw.map(str::trim).filter(|s| !s.is_empty())?;
    let mut includes: Vec<String> = Vec::new();
    let mut excludes: Vec<String> = Vec::new();
    let mut any = false;
    for part in raw.split(',') {
        let token = part.trim();
        match token.to_ascii_lowercase().as_str() {
            "" | "all" | "*" => any = true,
            "other" => excludes.extend(known_kinds()),
            group => {
                let canonical = normalize_kind(group);
                match KIND_GROUP_MEMBERS
                    .iter()
                    .find(|(name, _)| *name == canonical)
                {
                    Some((_, members)) => includes.extend(members.iter().map(|m| (*m).to_owned())),
                    None => includes.push(canonical),
                }
            }
        }
    }
    if any || (includes.is_empty() && excludes.is_empty()) {
        return None;
    }
    includes.sort();
    includes.dedup();
    excludes.sort();
    excludes.dedup();
    let mut parts: Vec<String> = Vec::new();
    let mut args: Vec<String> = Vec::new();
    if !includes.is_empty() {
        let holes = vec!["?"; includes.len()].join(", ");
        parts.push(format!("{col} IN ({holes})"));
        args.extend(includes);
    }
    if !excludes.is_empty() {
        let holes = vec!["?"; excludes.len()].join(", ");
        parts.push(format!("{col} NOT IN ({holes})"));
        args.extend(excludes);
    }
    Some((parts.join(" AND "), args))
}

/// 状态过滤子句：支持精确值、逗号分隔多值，以及聚合桶 `closed` 和 `active`/`queue`。
pub fn status_clause(raw: Option<&str>, col: &str) -> Option<(String, Vec<String>)> {
    let raw = raw.map(str::trim).filter(|s| !s.is_empty())?;
    let mut includes: Vec<String> = Vec::new();
    let mut excludes: Vec<String> = Vec::new();
    let mut any = false;
    for part in raw.split(',') {
        match part.trim().to_ascii_lowercase().as_str() {
            "" | "all" | "*" => any = true,
            "closed" | "close" => {
                excludes.extend(ACTIVE_STATUSES.iter().map(|s| (*s).to_owned()));
            }
            "active" | "queue" => {
                includes.extend(ACTIVE_STATUSES.iter().map(|s| (*s).to_owned()));
            }
            other => includes.push(normalize_status(other).unwrap_or_else(|| other.to_owned())),
        }
    }
    if any || (includes.is_empty() && excludes.is_empty()) {
        return None;
    }
    includes.sort();
    includes.dedup();
    excludes.sort();
    excludes.dedup();
    let mut parts: Vec<String> = Vec::new();
    let mut args: Vec<String> = Vec::new();
    if !includes.is_empty() {
        let holes = vec!["?"; includes.len()].join(", ");
        parts.push(format!("{col} IN ({holes})"));
        args.extend(includes);
    }
    if !excludes.is_empty() {
        let holes = vec!["?"; excludes.len()].join(", ");
        parts.push(format!("{col} NOT IN ({holes})"));
        args.extend(excludes);
    }
    Some((parts.join(" AND "), args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_helpers_normalize_kinds_and_stages() {
        assert_eq!(normalize_kind(""), "problem");
        assert_eq!(normalize_kind("需求"), "requirement");
        assert_eq!(normalize_kind("Chore"), "chore");
        assert_eq!(kind_group("bug"), "problem");
        assert_eq!(kind_group("feature"), "requirement");
        assert_eq!(kind_group("chore"), "other");

        assert_eq!(normalize_status("in_progress"), Some("handling".to_owned()));
        assert_eq!(normalize_status("待验收"), Some("review".to_owned()));
        assert_eq!(workflow_stage_for_status("backlog"), "backlog");
        assert_eq!(workflow_stage_for_status("review"), "review");
        assert_eq!(workflow_stage_for_status("dismissed"), "done");

        assert_eq!(infer_workflow_stage_from_list_name("需求池"), "backlog");
        assert_eq!(infer_workflow_stage_from_list_name("开发中"), "handling");
        assert_eq!(infer_workflow_stage_from_list_name("测试验收"), "review");
        assert_eq!(infer_workflow_stage_from_list_name("已上线"), "done");
        assert_eq!(infer_workflow_stage_from_list_name("待办"), "open");

        assert!(is_active_status("open"));
        assert!(is_active_status("review"));
        assert!(!is_active_status("done"));
        assert!(is_terminal_status("dismissed"));
        assert!(!is_terminal_status("blocked"));

        let (k_sql, k_args) = kind_clause(Some("problem,optimization"), "t.kind").unwrap();
        assert!(k_sql.contains("t.kind IN"));
        assert_eq!(k_args, vec!["bug", "optimization", "problem"]);

        let (s_sql, s_args) = status_clause(Some("closed"), "t.workflow_status").unwrap();
        assert!(s_sql.contains("t.workflow_status NOT IN"));
        assert_eq!(s_args, vec!["handling", "open", "review"]);
    }
}
