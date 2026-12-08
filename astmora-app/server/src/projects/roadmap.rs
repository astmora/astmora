//! ROADMAP.md 里程碑解析服务（工单 #45 · M2-E1）。
//!
//! 项目工作台此前完全没有「路线图」维度：Active 里程碑、Epic 收口进度与
//! Exit Criteria 只存在于 Markdown 源文件里，人类每次都要开文件看。
//! 这里提供 `GET /api/projects/{id}/roadmap`：
//! 1. 解析项目根目录的 `ROADMAP.md`，提取里程碑段落（M1/M2/M3…）、
//!    状态（✅ 已收口 / 🟢 Active / 🔵 远期…）、Epic（`[M2-Ex] 名称`）
//!    与 Exit Criteria 条目（句首 ✅ 可标记已达成）；
//! 2. 关联 `work-issues`：按标题中的 `[Mx-Ex]` Epic 标签聚合每个 Epic 的
//!    done/total 工单数与在途清单（工单库是状态的唯一真源）；
//! 3. 降级安全：文件缺失 / 非 UTF-8 / 无里程碑结构时返回
//!    `{ available: false, reason }`（HTTP 200），前端渲染占位卡，不报错。

use std::{collections::BTreeMap, path::Path};

use axum::{
    extract::{Path as AxumPath, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{models::ProjectTask, router, ProjectEngine};
use crate::http::ApiError;
use crate::projects::GlobalTaskFilter;

/// 路线图解析的最大读取字节数（防御异常大文件；真实 ROADMAP 均远小于此）。
const MAX_ROADMAP_BYTES: u64 = 4 * 1024 * 1024;

// ---------------------------------------------------------------------------
// 数据模型（对外 JSON 契约）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct RoadmapIssueRef {
    pub id: i64,
    pub task_id: String,
    pub status: String,
    pub kind: String,
    pub title: String,
    pub handler: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct RoadmapEpic {
    /// Epic 标签（`M2-E1`），来自 ROADMAP 标题的 `[M2-E1]`。
    pub tag: String,
    /// Epic 名称（`[M2-E1] xxx：yyy` 的名称段，已清理加粗标记）。
    pub title: String,
    /// ROADMAP 中该 Epic 的原文行（去列表符号），供 UI 直接展示。
    pub description: String,
    /// 关联工单 done 数（按 `[M2-Ex]` 标签聚合，工单库为状态真源）。
    pub done: u32,
    /// 关联工单总数。
    pub total: u32,
    /// 在途（非收口）工单清单，直达 `/issues`。
    pub open_issues: Vec<RoadmapIssueRef>,
    /// `done / total`（无关联工单时为 null，交由前端按 ROADMAP 文本呈现）。
    pub progress: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoadmapExitCriterion {
    pub text: String,
    /// ROADMAP 文本中以 ✅ 显式标记已达成。
    pub marked_done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoadmapMilestone {
    /// 里程碑标识（`M1` / `M2` / `M3`，来自小节标题）。
    pub id: String,
    /// 原始标题（去掉 `### ` 与状态 emoji 后的正文）。
    pub title: String,
    /// `done` / `active` / `later` / `planned`。
    pub status: String,
    /// 文件中出现的状态标记（`✅` / `🟢` / `🔵`…），无则为空。
    pub marker: String,
    /// 收口日期（如「2026-12-06 23:49 收口」），仅已收口里程碑通常有值。
    pub closed_at: String,
    /// 阶段目标（`**阶段目标**：` 冒号后）。
    pub goal: String,
    /// 收口评审链接（`[xxx](./docs/...)` 中提取的相对地址）。
    pub review: String,
    /// 小节排序（文件出现顺序，从 1 开始）。
    pub order: u32,
    /// Epic 卡集合（`[Mx-Ex]` 标题行）。
    pub epics: Vec<RoadmapEpic>,
    /// Exit Criteria 条目（`[Mx 收口验收标准]` 列表）。
    pub exit_criteria: Vec<RoadmapExitCriterion>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoadmapDoc {
    pub available: bool,
    /// 不可用原因（available=false 时给人类看的短句）。
    pub reason: String,
    /// 活跃里程碑 id（无显式 Active 标记时：第一个非 ✅ 的规划中里程碑）。
    pub active_id: String,
    /// 路线图源文件相对路径。
    pub source: String,
    pub milestones: Vec<RoadmapMilestone>,
}

// ---------------------------------------------------------------------------
// 纯函数解析器
// ---------------------------------------------------------------------------

fn clean_md_emphasis(raw: &str) -> String {
    raw.replace("**", "").replace('*', "")
}

/// `[M2-E1]` 风格 Epic 标签的轻量解析：返回内部 `M2-E1`。
fn epic_tag_of(line: &str) -> Option<String> {
    // `[M2-E1] ...` / `M2-E1）...`：定位括号包裹（若存在），否则取冒号前整段，
    // 再在内部串中找 `Mx` 或 `Mx-Ey`。
    // 注意不能用 `by_ref().take_while()` 后再 collect：take_while 停止位会把
    // `-` 消耗掉，导致 `-E1` 尾巴解析错位（历史 bug，见单测 groups_epics_by_tag）。
    let trimmed = line.trim();
    let inner: &str = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else if let Some(rest) = trimmed.strip_prefix('（') {
        rest.split('）').next().unwrap_or(rest)
    } else if let Some(rest) = trimmed.strip_prefix('(') {
        rest.split(')').next().unwrap_or(rest)
    } else {
        trimmed.split(['：', ':']).next().unwrap_or(trimmed)
    };
    let inner = inner.trim();
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'M' || c == b'm' {
            let dstart = i + 1;
            let mut j = dstart;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > dstart {
                let mut tag = format!("M{}", &inner[dstart..j]);
                if j + 2 < bytes.len()
                    && bytes[j] == b'-'
                    && (bytes[j + 1] == b'E' || bytes[j + 1] == b'e')
                {
                    let estart = j + 2;
                    let mut k = estart;
                    while k < bytes.len() && bytes[k].is_ascii_digit() {
                        k += 1;
                    }
                    if k > estart {
                        tag = format!("{}-E{}", tag, &inner[estart..k]);
                    }
                }
                return Some(tag);
            }
        }
        i += 1;
    }
    None
}

/// 从标题正文提取 `M1` / `M2`（`M` + 数字）。
fn milestone_id_from(head: &str) -> Option<String> {
    let cleaned = clean_md_emphasis(head);
    let scan = |s: &str| -> Option<String> {
        let start = s.find(['M', 'm'])?;
        let rest = &s[start + 1..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        Some(format!("M{digits}"))
    };
    scan(&cleaned)
        .or_else(|| epic_tag_of(&cleaned).map(|t| t.split('-').next().unwrap().to_owned()))
}

/// 状态解析优先级：显式「当前活跃 / Active」> ✅ 已收口标记 > Later/远期。
fn milestone_status(marker: &str, title: &str) -> &'static str {
    let lower = title.to_lowercase();
    if lower.contains("active") || title.contains("当前活跃") {
        return "active";
    }
    if marker.contains('✅') || marker.contains("✔") {
        return "done";
    }
    if lower.contains("later") || title.contains("远期") {
        return "later";
    }
    "planned"
}

fn after_colon(line: &str) -> &str {
    let pos = match line.find('：').or_else(|| line.find(':')) {
        Some(pos) => pos,
        None => return line.trim(),
    };
    // 半角/全角冒号统一按「字节序号 + 冒号字节长度」切，避免拿 char 字面量
    // 当索引运算符（`'：'.len_utf8()` 是合法的，但 ':' 分支曾误写成 u8/char 混比）。
    let colon_len = line[pos..].chars().next().map_or(1, |c| c.len_utf8());
    line[pos + colon_len..].trim()
}

/// `- item` / `1. item` / `1、item` 统一去列表前缀。
fn strip_list_prefix(line: &str) -> &str {
    let t = line.trim();
    if let Some(rest) = t.strip_prefix("- ") {
        return rest.trim();
    }
    if let Some(rest) = t.strip_prefix('-') {
        return rest.trim();
    }
    let mut chars = t.chars();
    let mut digits = 0usize;
    while let Some(c) = chars.clone().next() {
        if c.is_ascii_digit() {
            digits += 1;
            chars.next();
        } else {
            break;
        }
    }
    if digits > 0 {
        if let Some(c) = chars.clone().next() {
            if c == '.' || c == '、' || c == '．' || c == ')' {
                chars.next();
                if let Some(sp) = chars.clone().next() {
                    if sp == ' ' || sp == '\u{00a0}' {
                        chars.next();
                    }
                }
                return chars.as_str().trim();
            }
        }
    }
    t
}

fn is_numbered_list(line: &str) -> bool {
    let t = line.trim_start();
    let mut idx = 0usize;
    let bytes = t.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    idx > 0
        && idx < bytes.len()
        && (bytes[idx] == b'.' || t[idx..].starts_with('、') || bytes[idx] == b')')
}

/// 从「**收口评审**：[xxx](./docs/...) —— 备注」提取链接地址。
fn extract_review_link(line: &str) -> String {
    let Some(start) = line.find("](") else {
        return String::new();
    };
    let rest = &line[start + 2..];
    let Some(end) = rest.find(')') else {
        return String::new();
    };
    rest[..end].trim().to_owned()
}

/// 从标题行提取 `YYYY-MM-DD` 或 `YYYY-MM-DD HH:MM`（首个命中，带时间优先）。
fn extract_quoted_date(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let is_d = |b: u8| b.is_ascii_digit();
    let mut idx = 0;
    while idx + 10 <= bytes.len() {
        if is_d(bytes[idx])
            && is_d(bytes[idx + 1])
            && is_d(bytes[idx + 2])
            && is_d(bytes[idx + 3])
            && bytes[idx + 4] == b'-'
            && is_d(bytes[idx + 5])
            && is_d(bytes[idx + 6])
            && bytes[idx + 7] == b'-'
            && is_d(bytes[idx + 8])
            && is_d(bytes[idx + 9])
        {
            let mut end = idx + 10;
            if end + 6 <= bytes.len()
                && bytes[end] == b' '
                && is_d(bytes[end + 1])
                && is_d(bytes[end + 2])
                && bytes[end + 3] == b':'
                && is_d(bytes[end + 4])
                && is_d(bytes[end + 5])
            {
                end += 6;
            }
            return raw[idx..end].to_owned();
        }
        idx += 1;
    }
    String::new()
}

#[derive(Default)]
struct MilestoneDraft {
    id: String,
    title: String,
    marker: String,
    closed_at: String,
    goal: String,
    review: String,
    order: u32,
    epics: Vec<RoadmapEpic>,
    exit_criteria: Vec<RoadmapExitCriterion>,
}

/// `[M2-E1] 名称：描述` → `名称`（在冒号或括号补充说明处截断）。
fn epic_display_name(cleaned: &str) -> String {
    if let Some(end) = cleaned.find(']') {
        let after = cleaned[end + 1..].trim();
        let cut = after.find(['：', ':', '（', '(']).unwrap_or(after.len());
        return after[..cut].trim().to_owned();
    }
    cleaned.to_owned()
}

/// 核心解析函数：把 ROADMAP.md 文本归一为结构化路线图。
pub fn parse_roadmap(md: &str) -> RoadmapDoc {
    let mut milestones: Vec<MilestoneDraft> = Vec::new();
    let mut current: Option<MilestoneDraft> = None;
    let mut in_epic_section = false;
    let mut in_exit_section = false;

    for raw_line in md.lines() {
        let trimmed = raw_line.trim();

        // 标题行：里程碑小节（`### ✅ M1（…）`）开新段；其他标题结束当前段。
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            let head = trimmed.trim_start_matches('#').trim();
            let marker: String = head
                .chars()
                .take_while(|c| !c.is_ascii_alphanumeric() && *c != '#')
                .collect::<String>()
                .trim()
                .to_owned();
            let body_raw: String = if marker.is_empty() {
                head.to_owned()
            } else {
                head.trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
                    .trim_start()
                    .to_owned()
            };
            let ms_id = if level >= 2 {
                milestone_id_from(&body_raw)
            } else {
                None
            };
            if let Some(ms_id) = ms_id {
                if let Some(prev) = current.take() {
                    milestones.push(prev);
                }
                current = Some(MilestoneDraft {
                    id: ms_id,
                    closed_at: extract_quoted_date(&body_raw),
                    title: clean_md_emphasis(&body_raw),
                    marker,
                    order: milestones.len() as u32 + 1,
                    ..Default::default()
                });
            } else if level >= 2 {
                // 二级以上非里程碑标题（如「## 4. 快慢双环运作」）结束当前里程碑。
                if let Some(prev) = current.take() {
                    milestones.push(prev);
                }
            }
            in_epic_section = false;
            in_exit_section = false;
            continue;
        }

        let Some(ms) = current.as_mut() else {
            continue;
        };

        if trimmed.contains("**收口评审**") {
            ms.review = extract_review_link(trimmed);
            continue;
        }
        if trimmed.contains("**阶段目标**") {
            ms.goal = after_colon(trimmed).to_owned();
            continue;
        }

        let compact = trimmed.replace([' ', '　'], "").to_lowercase();
        let is_list = trimmed.starts_with('-');
        let is_numbered = is_numbered_list(trimmed);

        // Epic 子区头：`- **核心 Epic**：` / `- **核心方向**：`
        if is_list && (compact.contains("核心epic") || compact.contains("核心方向")) {
            in_epic_section = true;
            in_exit_section = false;
            continue;
        }
        // **阶段目标**：属于「核心 Epic」小节内的第一条（见 SAMPLE），是目标行不是 Epic。
        if is_list && compact.contains("**阶段目标**") {
            in_epic_section = true;
            in_exit_section = false;
            continue;
        }
        // Exit Criteria 子区头：`- **M2 收口验收标准**：`
        if is_list
            && (compact.contains("收口验收标准")
                || compact.contains("验收标准")
                || compact.contains("exitcriteria"))
        {
            in_exit_section = true;
            in_epic_section = false;
            continue;
        }

        if in_exit_section {
            // 其他加粗小节头（如 `- **遗留移交 M2**：`）结束 Exit 区。
            if trimmed.starts_with("- **") && trimmed.contains('：') {
                in_exit_section = false;
                continue;
            }
            if is_list || is_numbered {
                // `───` 分隔线不是 Exit 条目（strip 后为 `--`）。
                if trimmed == "---" || trimmed == "***" || trimmed == "___" {
                    continue;
                }
                let text = strip_list_prefix(trimmed);
                if !text.is_empty() && !text.starts_with('[') && !text.starts_with('-') {
                    let marked_done = text.starts_with('✅') || text.starts_with("✔");
                    let clean = if marked_done {
                        text.trim_start_matches(['✅', '✔']).trim()
                    } else {
                        text
                    };
                    if !clean.is_empty() {
                        ms.exit_criteria.push(RoadmapExitCriterion {
                            text: clean.to_owned(),
                            marked_done,
                        });
                    }
                }
                continue;
            }
            continue;
        }

        if in_epic_section && (is_list || is_numbered) {
            let text = strip_list_prefix(trimmed);
            let cleaned = clean_md_emphasis(text);
            if let Some(tag) = epic_tag_of(&cleaned) {
                ms.epics.push(RoadmapEpic {
                    tag,
                    title: epic_display_name(&cleaned),
                    description: cleaned.clone(),
                    ..Default::default()
                });
                continue;
            }
            // Epic 正文（缩进续行）挂到最后一个 Epic 上，保留 ROADMAP 原文供展示。
            if !cleaned.is_empty() {
                if let Some(last) = ms.epics.last_mut() {
                    last.description = if last.description.is_empty() {
                        cleaned.clone()
                    } else {
                        format!("{}\n{}", last.description, cleaned)
                    };
                }
            }
        }
    }
    if let Some(prev) = current.take() {
        milestones.push(prev);
    }

    let active_id = milestones
        .iter()
        .find(|m| milestone_status(&m.marker, &m.title) == "active")
        .map(|m| m.id.clone())
        .or_else(|| {
            milestones
                .iter()
                .find(|m| milestone_status(&m.marker, &m.title) == "planned")
                .map(|m| m.id.clone())
        })
        .unwrap_or_default();

    RoadmapDoc {
        available: true,
        reason: String::new(),
        active_id,
        source: "ROADMAP.md".to_owned(),
        milestones: milestones
            .into_iter()
            .map(|m| {
                let status = milestone_status(&m.marker, &m.title).to_owned();
                RoadmapMilestone {
                    id: m.id,
                    title: m.title,
                    status,
                    marker: m.marker,
                    closed_at: m.closed_at,
                    goal: m.goal,
                    review: m.review,
                    order: m.order,
                    epics: m.epics,
                    exit_criteria: m.exit_criteria,
                }
            })
            .collect(),
    }
}

// ---------------------------------------------------------------------------
// 工单聚合（`[Mx-Ex]` 标签 → done/total）
// ---------------------------------------------------------------------------

fn normalize_epic_tag(tag: &str) -> String {
    tag.trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim()
        .to_ascii_uppercase()
}

fn issue_status_group(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "done" | "fixed" | "dismissed" | "closed" => "done",
        _ => "open",
    }
}

fn project_slug_of_issue(raw: &str) -> String {
    let t = raw.trim().trim_end_matches(['/', '\\']);
    let stripped = t.strip_prefix("projects/").unwrap_or(t);
    let last = stripped.rsplit(['/', '\\']).next().unwrap_or(stripped);
    last.trim().to_ascii_lowercase()
}

fn root_slug(root: &Path) -> String {
    root.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn issue_belongs_to_project(task: &ProjectTask, slug: &str) -> bool {
    if slug.is_empty() {
        return true;
    }
    let p = project_slug_of_issue(&task.project_slug);
    let p = if p.is_empty() {
        project_slug_of_issue(&task.project_name)
    } else {
        p
    };
    p.is_empty() || p == slug
}

/// Epic 正文里 `#32` 形态的工单引用（兜底把未打标签的在途工单归入 Epic）。
fn referenced_issue_ids(epic: &RoadmapEpic) -> Vec<i64> {
    let mut ids = Vec::new();
    let bytes = epic.description.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            let mut j = i + 1;
            let mut digits = String::new();
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                digits.push(bytes[j] as char);
                j += 1;
            }
            if !digits.is_empty() {
                if let Ok(id) = digits.parse::<i64>() {
                    ids.push(id);
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    ids
}

fn attach_issue_aggregates(doc: &mut RoadmapDoc, tasks: &[ProjectTask]) {
    // 引用索引：epic tag → 被正文 `#seq` 点名的任务编号。
    let mut by_ref: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for ms in &doc.milestones {
        for epic in &ms.epics {
            let ids = referenced_issue_ids(epic);
            if !ids.is_empty() {
                by_ref
                    .entry(normalize_epic_tag(&epic.tag))
                    .or_default()
                    .extend(ids);
            }
        }
    }

    for ms in doc.milestones.iter_mut() {
        for epic in ms.epics.iter_mut() {
            let want = normalize_epic_tag(&epic.tag);
            let mut group: Vec<&ProjectTask> = tasks
                .iter()
                .filter(|t| {
                    let title_upper = t.title.to_ascii_uppercase();
                    title_upper.contains(&format!("[{want}"))
                })
                .collect();
            if let Some(ref_ids) = by_ref.get(&want).cloned() {
                for task in tasks {
                    if task.seq > 0
                        && ref_ids.contains(&task.seq)
                        && !group.iter().any(|g| g.id == task.id)
                    {
                        group.push(task);
                    }
                }
            }
            group.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
            group.dedup_by(|a, b| a.id == b.id);

            let total = group.len() as u32;
            let done = group
                .iter()
                .filter(|t| t.completed || issue_status_group(&t.workflow_status) == "done")
                .count() as u32;
            let open_issues = group
                .iter()
                .filter(|t| !t.completed && issue_status_group(&t.workflow_status) != "done")
                .map(|t| RoadmapIssueRef {
                    id: t.seq,
                    task_id: t.id.clone(),
                    status: t.workflow_status.clone(),
                    kind: t.kind.clone(),
                    title: t.title.clone(),
                    handler: t.handler.clone(),
                    updated_at: t.updated_at.clone(),
                })
                .collect();
            epic.done = done;
            epic.total = total;
            epic.open_issues = open_issues;
            epic.progress = if total > 0 {
                Some((done as f64) / (total as f64))
            } else {
                None
            };
        }
    }
}

// ---------------------------------------------------------------------------
// HTTP 层
// ---------------------------------------------------------------------------

fn roadmap_unavailable(reason: &str) -> RoadmapDoc {
    RoadmapDoc {
        available: false,
        reason: reason.to_owned(),
        active_id: String::new(),
        source: "ROADMAP.md".to_owned(),
        milestones: Vec::new(),
    }
}

pub async fn get_project_roadmap(
    State(engine): State<ProjectEngine>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let (root, _is_external) = router::resolve_project_root_path(&engine, &id)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let doc = load_roadmap(&root, &engine);
    Ok(Json(
        serde_json::to_value(doc).unwrap_or_else(|_| json!({})),
    ))
}

fn load_roadmap(root: &Path, engine: &ProjectEngine) -> RoadmapDoc {
    let path = root.join("ROADMAP.md");
    if !path.is_file() {
        return roadmap_unavailable("项目根目录未找到 ROADMAP.md");
    }
    let Ok(meta) = std::fs::metadata(&path) else {
        return roadmap_unavailable("ROADMAP.md 读取失败");
    };
    if meta.len() > MAX_ROADMAP_BYTES {
        return roadmap_unavailable("ROADMAP.md 文件过大，已跳过解析");
    }
    let Ok(bytes) = std::fs::read(&path) else {
        return roadmap_unavailable("ROADMAP.md 读取失败");
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return roadmap_unavailable("ROADMAP.md 不是有效的 UTF-8 文本");
    };
    let mut doc = parse_roadmap(&text);
    if doc.milestones.is_empty() {
        return roadmap_unavailable("ROADMAP.md 中未找到里程碑结构");
    }
    // 关联统一任务看板聚合（失败时保持 0 关联继续渲染）。
    if let Ok(tasks) = engine.store.list_tasks_global(GlobalTaskFilter {
        limit: Some(500),
        ..Default::default()
    }) {
        let slug = root_slug(root);
        let scoped: Vec<ProjectTask> = tasks
            .into_iter()
            .filter(|t| issue_belongs_to_project(t, &slug))
            .collect();
        attach_issue_aggregates(&mut doc, &scoped);
    }
    doc
}

// ---------------------------------------------------------------------------
// 单元测试（Active 提取 / Epic 分组 / Exit Criteria / 工单聚合 / 缺文件降级）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"# Astmora 长期产品与工程演进路线图（ROADMAP.md）

> **定位**：本文件是自治团队的长期战略真源。

## 1. 北极星愿景与核心护城河

**北极星定位**：打造可自主持续进化的工作台。

## 2. 明确不做清单（Non-Goals · 防跑偏红线）

## 3. 分阶段演进里程碑（Now / Next / Later）

### ✅ M1（已完成 · 2026-12-06 23:49 收口）：多端核心体验无断点 & 自治闭环稳定化
- **收口评审**：[docs/roadmap-reviews/2026-W49.md](./docs/roadmap-reviews/2026-W49.md) —— 四条 Exit Criteria 全部达成。
- **阶段目标**：消除 Web / 桌面端 / Android 真机核心高频路径上的功能阻断与状态错乱。
- **核心 Epic（同步映射至项目看板）**：
  - **[M1-E1] 多端问题看板与工单流转全端一致性**（含 `#4` Android 详情黑屏修复）
  - **[M1-E2] Web / 移动端高频管理页体验消障**
- **M1 收口验收标准（Exit Criteria）**：
  1. `#4`、`#15` 全部复测 `done`；
  2. Web 双视口全量走查且 P0/P1 阻断为 0；
  3. 单测与 `harness-eval --tier 1`（12/12）全绿。
- **遗留移交 M2**：#42 群聊搜索（人类编辑阻塞）、promote-prod（密封哈希待刷新）。

---

### 🟢 M2（当前活跃 · Active）：项目级长周期协作 & Zero-Trust 插件生态闭环
- **阶段目标**：把 Astmora 升级为「项目驱动的自治工作台」。
- **核心 Epic**：
  - **[M2-E1] 项目工作台与工单/路线图深度联动**：看板任务与 `work-issues` 双向状态同步。
  - **[M2-E2] Zero-Trust 插件生态一键发现、验签与热升级**（E2 在途（#32 插件生命周期））。
  - **[M2-E3] 桌面原生桥接与跨端设备协同稳健性**
  - **[M2-E4] 开源开发者 5 分钟开箱即用体验**
- **M2 收口验收标准**：
  - 新用户从零启动到跑通首条带工具对话 ≤ 5 分钟；
  - 看板 Epic 与工单双向联动零手工搬运；
  - 桌面端连续 20 次操控成功率 ≥ 95%。

---

### 🔵 M3（远期愿景 · Later）：全自主多端数字组织 & 持续进化飞轮
- **阶段目标**：形成长期复利组织形态。
- **核心方向**：
  - **[M3-E1] 自动化多端端到端回归套件**
  - **[M3-E2] 多人多设备 P2P Mesh 团队空间**

## 4. 快慢双环运作与路线图演进规则

1. **快环（每 30 分钟巡检）**：体验官先清 `[待复测]` 工单。
2. **慢环（每日架构收敛）**：核对当前 Active 里程碑看板进度。
"#;

    fn make_issue(id: i64, title: &str, status: &str, project: &str) -> ProjectTask {
        let completed = matches!(status, "done" | "fixed" | "dismissed" | "closed");
        ProjectTask {
            id: format!("task_test_{id}"),
            seq: id,
            kind: "feature".to_owned(),
            workflow_status: status.to_owned(),
            completed,
            title: title.to_owned(),
            project_slug: project.to_owned(),
            source: "user".to_owned(),
            handler: "proj-astmora".to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn parses_milestones_active_and_status() {
        let doc = parse_roadmap(SAMPLE);
        assert!(doc.available);
        assert_eq!(doc.milestones.len(), 3);
        assert_eq!(doc.active_id, "M2");
        let m1 = &doc.milestones[0];
        assert_eq!(m1.id, "M1");
        assert_eq!(m1.status, "done");
        assert_eq!(m1.closed_at, "2026-12-06 23:49");
        assert_eq!(m1.review, "./docs/roadmap-reviews/2026-W49.md");
        assert!(m1.goal.contains("功能阻断"));
        let m2 = &doc.milestones[1];
        assert_eq!(m2.status, "active");
        assert_eq!(m2.order, 2);
        let m3 = &doc.milestones[2];
        assert_eq!(m3.status, "later");
    }

    #[test]
    fn groups_epics_by_tag() {
        let doc = parse_roadmap(SAMPLE);
        let m2 = &doc.milestones[1];
        assert_eq!(m2.epics.len(), 4);
        assert_eq!(m2.epics[0].tag, "M2-E1");
        assert_eq!(m2.epics[0].title, "项目工作台与工单/路线图深度联动");
        assert_eq!(m2.epics[1].tag, "M2-E2");
        assert_eq!(m2.epics[3].tag, "M2-E4");
        assert!(m2.epics[0].description.contains("双向状态同步"));
        // M1 与 M3 的 Epic 同样识别。
        assert_eq!(doc.milestones[0].epics.len(), 2);
        assert_eq!(doc.milestones[2].epics.len(), 2);
    }

    #[test]
    fn parses_exit_criteria_and_skips_handover_notes() {
        let doc = parse_roadmap(SAMPLE);
        let m1 = &doc.milestones[0];
        assert_eq!(m1.exit_criteria.len(), 3);
        assert!(m1.exit_criteria[0].text.contains("复测"));
        // 「遗留移交 M2」是加粗小节头，不能混入 Exit Criteria。
        assert!(!m1.exit_criteria.iter().any(|c| c.text.contains("遗留移交")));
        let m2 = &doc.milestones[1];
        assert_eq!(m2.exit_criteria.len(), 3);
        assert!(m2.exit_criteria[0].text.contains("≤ 5 分钟"));
        assert!(m2.exit_criteria[2].text.contains("≥ 95%"));
    }

    #[test]
    fn aggregates_issue_stats_by_epic_tag() {
        let mut doc = parse_roadmap(SAMPLE);
        let issues = vec![
            make_issue(
                29,
                "[M2-E1] 工单状态流转后看板任务零自动同步",
                "done",
                "astmora",
            ),
            make_issue(
                36,
                "[M2-E1] 看板任务完成不回写工单",
                "done",
                "projects/astmora",
            ),
            make_issue(
                45,
                "[M2-E1] ROADMAP 里程碑在 Web 工作台零呈现",
                "handling",
                "astmora",
            ),
            make_issue(
                32,
                "[M2-E2] 插件只进不出：无卸载/升级/回滚",
                "handling",
                "astmora",
            ),
            make_issue(30, "[M2-E4] 开源新用户开箱断点", "done", "astmora"),
            make_issue(99, "[别的项目] 不相关工单", "handling", "myo"),
        ];
        attach_issue_aggregates(&mut doc, &issues);
        let m2 = &doc.milestones[1];
        let e1 = &m2.epics[0];
        assert_eq!((e1.done, e1.total), (2, 3));
        assert_eq!(e1.open_issues.len(), 1);
        assert_eq!(e1.open_issues[0].id, 45);
        let e2 = &m2.epics[1];
        // E2 命中标题标签 + 正文 `#32` 引用（同一单去重）。
        assert_eq!((e2.done, e2.total), (0, 1));
        assert_eq!(e2.open_issues[0].id, 32);
        let e4 = &m2.epics[3];
        assert_eq!((e4.done, e4.total), (1, 1));
        assert_eq!(e4.progress, Some(1.0));
    }

    #[test]
    fn issue_scope_filters_by_project_slug() {
        let mut doc = parse_roadmap(SAMPLE);
        let issues = vec![
            make_issue(45, "[M2-E1] ROADMAP 零呈现", "handling", "astmora"),
            make_issue(
                46,
                "[M2-E1] 看板新建任务无法进入工程队列",
                "handling",
                "myo",
            ),
        ];
        attach_issue_aggregates(&mut doc, &issues);
        let e1 = &doc.milestones[1].epics[0];
        // 调用方先按 project slug 过滤后再聚合（此处直接验证聚合忠实于输入）。
        assert_eq!(e1.total, 2);
        // 过滤函数本身：
        assert!(issue_belongs_to_project(&issues[0], "astmora"));
        assert!(!issue_belongs_to_project(&issues[1], "astmora"));
        assert!(issue_belongs_to_project(&issues[1], "myo"));
        assert!(issue_belongs_to_project(
            &make_issue(1, "无项目工单", "open", ""),
            "astmora"
        ));
    }

    #[test]
    fn missing_file_degrades_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        let engine =
            crate::projects::ProjectEngine::open(dir.path().join("data"), dir.path().to_path_buf())
                .unwrap();
        let doc = load_roadmap(dir.path(), &engine);
        assert!(!doc.available);
        assert!(doc.reason.contains("未找到"));
        assert!(doc.milestones.is_empty());
    }

    #[test]
    fn legacy_project_meta_gets_roadmap_app_injected() {
        use super::super::store::ensure_roadmap_app_for_test;
        // 旧版 apps（无 roadmap）读取时幂等补齐，插在 analysis 之后。
        let legacy = r#"{"apps":[{"app_type":"board","label":"看板"},{"app_type":"list","label":"列表"},{"app_type":"analysis","label":"概况"},{"app_type":"activity","label":"动态"}]}"#;
        let meta = ensure_roadmap_app_for_test(legacy);
        let tags: Vec<&str> = meta.apps.iter().map(|a| a.app_type.as_str()).collect();
        assert_eq!(
            tags,
            vec!["board", "list", "analysis", "roadmap", "activity"]
        );
        // 已有 roadmap（用户自定义或新项目）不再重复注入。
        let fresh = r#"{"apps":[{"app_type":"board","label":"看板"},{"app_type":"roadmap","label":"我的路线图"}]}"#;
        let meta2 = ensure_roadmap_app_for_test(fresh);
        assert_eq!(meta2.apps.len(), 2);
        assert_eq!(meta2.apps[1].label, "我的路线图");
        // 空 apps（被显式清空的项目）不注入。
        let emptied = r#"{"apps":[]}"#;
        let meta3 = ensure_roadmap_app_for_test(emptied);
        assert!(meta3.apps.is_empty());
    }

    #[test]
    fn empty_or_unstructured_roadmap_degrades() {
        let doc = parse_roadmap("# 只有标题没有里程碑");
        assert!(doc.milestones.is_empty());
        assert!(doc.active_id.is_empty());
    }
}
