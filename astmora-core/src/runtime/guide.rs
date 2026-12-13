//! Living Agent Work Guide (`GUIDE.md`) loader, evolution helper, and 0-Token Context Route Classifier.
//!
//! Each agent can maintain a human- and hub-editable Markdown work guide at:
//!   `<workspace_root>/_ai/guides/<agent_id>.md`
//!
//! When present, `GUIDE.md` is hot-loaded into the static system prompt prefix (superseding
//! legacy escaped `agent.json.system_prompt` while remaining 100% backward compatible when absent).
//!
//! Alongside `GUIDE.md`, `classify_context_route` runs a deterministic 0-token classifier on each
//! turn to emit a compact `<context-route-hint>` ephemeral turn note (outside `static_prefix`, so
//! LLM KV prompt cache stability is preserved).

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::domain::{AgentConfig, HotSession, SessionKind};
use crate::llm::MessageRole;

/// Hard safety cap on a single `GUIDE.md` file loaded into the system prompt.
pub const MAX_GUIDE_CHARS: usize = 8_000;
const MAX_COMPANION_MEMORY_CHARS: usize = 3_000;
const MAX_VISION_CHARTER_CHARS: usize = 1_800;

/// Managed evolution section heading inside every `GUIDE.md`. Autonomous evolution may ONLY
/// edit bullets inside this section; everything above it (redlines, permissions, role core)
/// is strictly immutable to automated evolution.
pub const EVOLUTION_SECTION_HEADING: &str = "## 已内化进化条款";

/// Hard upper bound on evolved clauses inside `## 已内化进化条款` (prevents guide bloat).
pub const MAX_EVOLUTION_CLAUSES: usize = 8;

/// Hard character budget for the entire `## 已内化进化条款` section.
pub const MAX_EVOLUTION_ZONE_CHARS: usize = 1_200;

/// Relative directory under `workspace_root` storing per-agent work guides.
pub const GUIDES_REL_DIR: &str = "_ai/guides";

/// Fallback guide filename used when an agent has neither `<id>.md` nor legacy `system_prompt`.
pub const DEFAULT_GUIDE_FILENAME: &str = "_default.md";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuideClauseOp {
    Add {
        clause: String,
    },
    Replace {
        match_pattern: String,
        new_clause: String,
    },
    Remove {
        match_pattern: String,
    },
    Compact {
        clauses: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideEvolutionOutcome {
    pub changed: bool,
    pub path: PathBuf,
    pub previous_content: String,
    pub new_content: String,
    pub clause_count: usize,
    pub evicted_clauses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedGuide {
    pub path: PathBuf,
    pub content: String,
    pub is_default: bool,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteChannel {
    FastPath,
    OrderedChain,
}

impl RouteChannel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FastPath => "fast_path",
            Self::OrderedChain => "ordered_chain",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteDecision {
    pub channel: RouteChannel,
    pub reason: &'static str,
    pub skip_pre_turn_recall: bool,
    pub hint_xml: String,
}

/// Sanitize an agent id into a safe file stem (defends against path traversal).
pub fn sanitize_guide_id(agent_id: &str) -> String {
    let cleaned: String = agent_id
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "_unknown".to_owned()
    } else {
        cleaned
    }
}

pub fn guides_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join(GUIDES_REL_DIR)
}

pub fn agent_guide_path(workspace_root: &Path, agent_id: &str) -> PathBuf {
    guides_dir(workspace_root).join(format!("{}.md", sanitize_guide_id(agent_id)))
}

pub fn default_guide_path(workspace_root: &Path) -> PathBuf {
    guides_dir(workspace_root).join(DEFAULT_GUIDE_FILENAME)
}

fn read_guide_file(path: &Path, is_default: bool) -> Option<LoadedGuide> {
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.chars();
    let content_str: String = chars.by_ref().take(MAX_GUIDE_CHARS).collect();
    let truncated = chars.next().is_some();
    let content = if truncated {
        format!("{content_str}\n\n...(GUIDE.md truncated at {MAX_GUIDE_CHARS} chars)")
    } else {
        content_str
    };
    Some(LoadedGuide {
        path: path.to_path_buf(),
        content,
        is_default,
        truncated,
    })
}

/// Hot-load the agent's `GUIDE.md` from `<workspace_root>/_ai/guides/<agent_id>.md`.
///
/// Precedence:
/// 1. `<workspace_root>/_ai/guides/<agent_id>.md` (always wins if present & non-empty)
/// 2. If `allow_default_fallback` is true (e.g. legacy `agent.system_prompt` is empty),
///    falls back to `<workspace_root>/_ai/guides/_default.md`.
pub fn load_agent_guide(
    workspace_root: &Path,
    agent_id: &str,
    allow_default_fallback: bool,
) -> Option<LoadedGuide> {
    let specific = agent_guide_path(workspace_root, agent_id);
    if let Some(loaded) = read_guide_file(&specific, false) {
        return Some(loaded);
    }
    if allow_default_fallback {
        let fallback = default_guide_path(workspace_root);
        if let Some(loaded) = read_guide_file(&fallback, true) {
            return Some(loaded);
        }
    }
    None
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}\n...(truncated at {max_chars} chars)")
    } else {
        head
    }
}

/// Extract the top charter section (`## 0. ...` before `## 1.`) from `VISION_ROADMAP.md`
/// (or its first `MAX_VISION_CHARTER_CHARS` if no `## 1.` heading exists).
fn extract_vision_charter_section(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let slice = if let Some(idx) = trimmed.find("\n## 1.") {
        &trimmed[..idx]
    } else if let Some(idx) = trimmed.find("\n## 1 ") {
        &trimmed[..idx]
    } else {
        trimmed
    };
    truncate_chars(slice, MAX_VISION_CHARTER_CHARS)
}

/// Hot-load the Hub's living constitution (`COMPANION_MEMORY.md` + `VISION_ROADMAP.md` Charter)
/// from `<workspace_root>/_ai/hub-mind/`. Used for `intelligence-hub/main`.
pub fn load_hub_constitution(workspace_root: &Path) -> Option<String> {
    load_hub_constitution_inner(workspace_root, true)
}

/// Scoped hub constitution loader:
/// - `main` (`SessionKind::Main`): loads `COMPANION_MEMORY.md` + `VISION_ROADMAP.md` Charter.
/// - `brain-ops`: loads ONLY `VISION_ROADMAP.md` Charter (keeps companion persona out of ops).
/// - All other hub sessions (`Fork`, `bg-evolve-*`, `bg-gatekeeper-*`, `bg-companion-*`,
///   `Compact`, `Review`): returns `None` (`bg-companion-*` injects `COMPANION_MEMORY.md` itself).
pub fn load_hub_constitution_for_session(
    workspace_root: &Path,
    session_id: &str,
    session_kind: SessionKind,
) -> Option<String> {
    if session_kind == SessionKind::Main && session_id == crate::domain::MAIN_SESSION_ID {
        load_hub_constitution_inner(workspace_root, true)
    } else if crate::domain::is_hub_mind_session_id(session_id) {
        load_hub_constitution_inner(workspace_root, false)
    } else {
        None
    }
}

fn load_hub_constitution_inner(workspace_root: &Path, include_companion: bool) -> Option<String> {
    let hub_mind_dir = workspace_root.join("_ai").join("hub-mind");
    let mut sections = Vec::new();
    if include_companion {
        if let Ok(raw) = std::fs::read_to_string(hub_mind_dir.join("COMPANION_MEMORY.md")) {
            let t = raw.trim();
            if !t.is_empty() {
                sections.push(truncate_chars(t, MAX_COMPANION_MEMORY_CHARS));
            }
        }
    }
    if let Ok(raw) = std::fs::read_to_string(hub_mind_dir.join("VISION_ROADMAP.md")) {
        let charter = extract_vision_charter_section(&raw);
        if !charter.is_empty() {
            sections.push(charter);
        }
    }
    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n---\n\n"))
    }
}

fn short_sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in digest.iter().take(8) {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Build a deterministic `(hash, markdown_bundle)` representing the agent's live persona name,
/// `GUIDE.md`, and (for `intelligence-hub`) its companion memory + vision charter.
///
/// Used by ACP resumed sessions to hot-sync any guide/name/constitution changes on the very next
/// turn without restarting the ACP session — achieving 100% parity with API turns.
pub fn build_live_guide_sync_bundle(
    agent: &AgentConfig,
    workspace_root: &Path,
) -> Option<(String, String)> {
    build_live_guide_sync_bundle_for_session(
        agent,
        workspace_root,
        crate::domain::MAIN_SESSION_ID,
        SessionKind::Main,
    )
}

pub fn build_live_guide_sync_bundle_for_session(
    agent: &AgentConfig,
    workspace_root: &Path,
    session_id: &str,
    session_kind: SessionKind,
) -> Option<(String, String)> {
    let legacy_empty = agent
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none();
    let guide = load_agent_guide(workspace_root, &agent.id, legacy_empty);
    let hub_constitution = if agent.is_hub {
        load_hub_constitution_for_session(workspace_root, session_id, session_kind)
    } else {
        None
    };
    if guide.is_none() && hub_constitution.is_none() {
        return None;
    }
    let mut parts = vec![format!(
        "### Active Identity\n- name: `{}`\n- agent_id: `{}`",
        agent.display_name(),
        agent.id
    )];
    if let Some(g) = guide {
        parts.push(format!("### Active Work Guide (GUIDE.md)\n{}", g.content));
    }
    if let Some(c) = hub_constitution {
        parts.push(format!(
            "### Active Companion Memory & Charter (陪伴记忆与宪章)\n{c}"
        ));
    }
    let bundle = parts.join("\n\n");
    let hash = short_sha256_hex(&bundle);
    Some((hash, bundle))
}

/// Write or overwrite `<workspace_root>/_ai/guides/<agent_id>.md`.
pub fn write_agent_guide(
    workspace_root: &Path,
    agent_id: &str,
    content: &str,
) -> std::io::Result<PathBuf> {
    let dir = guides_dir(workspace_root);
    std::fs::create_dir_all(&dir)?;
    let path = agent_guide_path(workspace_root, agent_id);
    std::fs::write(&path, content)?;
    Ok(path)
}

fn normalize_clause_bullet(raw: &str) -> Option<String> {
    let mut trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("- ") {
        trimmed = rest.trim();
    } else if let Some(rest) = trimmed.strip_prefix("* ") {
        trimmed = rest.trim();
    } else if let Some(rest) = trimmed.strip_prefix('-') {
        trimmed = rest.trim();
    }
    if trimmed.is_empty() {
        return None;
    }
    // Collapse internal newlines into single spaces so each clause stays a single clean bullet.
    let single_line = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if single_line.is_empty() {
        return None;
    }
    Some(format!("- {single_line}"))
}

fn is_placeholder_clause(bullet: &str) -> bool {
    bullet.contains("由智能中枢进化闭环自动") || bullet.contains("由中枢自进化闭环持续追加")
}

/// Split a `GUIDE.md` into `(protected_prefix, evolution_clauses, trailing_sections)` at
/// `## 已内化进化条款`. Everything before and after `EVOLUTION_SECTION_HEADING` is preserved
/// verbatim across autonomous evolution writes.
fn split_guide_zones(raw: &str) -> (String, Vec<String>, String) {
    if let Some(idx) = raw.find(EVOLUTION_SECTION_HEADING) {
        let protected = raw[..idx].trim_end().to_owned();
        let after = &raw[idx + EVOLUTION_SECTION_HEADING.len()..];
        let mut clauses = Vec::new();
        let mut trailing = String::new();
        let mut offset = 0usize;
        for chunk in after.split_inclusive('\n') {
            let t = chunk.trim();
            if t.starts_with("## ") {
                trailing = after[offset..].trim_end().to_owned();
                break;
            }
            if t.starts_with('-') || t.starts_with('*') {
                if let Some(norm) = normalize_clause_bullet(t) {
                    if !is_placeholder_clause(&norm) {
                        clauses.push(norm);
                    }
                }
            }
            offset += chunk.len();
        }
        (protected, clauses, trailing)
    } else {
        (raw.trim_end().to_owned(), Vec::new(), String::new())
    }
}

fn render_guide_zones(
    protected_prefix: &str,
    clauses: &[String],
    trailing_sections: &str,
) -> String {
    let body = if clauses.is_empty() {
        "- （由智能中枢进化闭环自动追加高复用经验条款）".to_owned()
    } else {
        clauses.join("\n")
    };
    let mut out = if protected_prefix.trim().is_empty() {
        format!("{EVOLUTION_SECTION_HEADING}\n{body}\n")
    } else {
        format!(
            "{}\n\n{EVOLUTION_SECTION_HEADING}\n{body}\n",
            protected_prefix.trim_end()
        )
    };
    if !trailing_sections.trim().is_empty() {
        out.push('\n');
        out.push_str(trailing_sections.trim_end());
        out.push('\n');
    }
    out
}

fn enforce_evolution_zone_budget(clauses: &mut Vec<String>) -> Vec<String> {
    let mut evicted = Vec::new();
    while clauses.len() > MAX_EVOLUTION_CLAUSES {
        evicted.push(clauses.remove(0));
    }
    loop {
        let total_chars: usize = clauses.iter().map(|c| c.chars().count() + 1).sum();
        if total_chars <= MAX_EVOLUTION_ZONE_CHARS || clauses.len() <= 1 {
            break;
        }
        evicted.push(clauses.remove(0));
    }
    evicted
}

/// Safely evolve ONLY the `## 已内化进化条款` zone of `<workspace_root>/_ai/guides/<agent_id>.md`.
///
/// Guarantees:
/// - Protected sections above `## 已内化进化条款` (routing, safety redlines, permissions) are untouched.
/// - Hard cap of `MAX_EVOLUTION_CLAUSES` (8) and `MAX_EVOLUTION_ZONE_CHARS` (1200 chars), FIFO-evicting
///   oldest clauses if full.
/// - Returns the exact `previous_content` snapshot so any bad evolution can be rolled back atomically.
pub fn apply_guide_evolution_op(
    workspace_root: &Path,
    agent_id: &str,
    op: GuideClauseOp,
) -> Result<GuideEvolutionOutcome, String> {
    let path = agent_guide_path(workspace_root, agent_id);
    let previous_content = std::fs::read_to_string(&path).unwrap_or_default();
    let (protected, mut clauses, trailing) = split_guide_zones(&previous_content);
    let mut changed = false;

    match op {
        GuideClauseOp::Add { clause } => {
            let Some(norm) = normalize_clause_bullet(&clause) else {
                return Ok(GuideEvolutionOutcome {
                    changed: false,
                    path,
                    previous_content: previous_content.clone(),
                    new_content: previous_content,
                    clause_count: clauses.len(),
                    evicted_clauses: Vec::new(),
                });
            };
            let norm_key = norm.to_lowercase();
            if !clauses.iter().any(|c| c.to_lowercase() == norm_key) {
                clauses.push(norm);
                changed = true;
            }
        }
        GuideClauseOp::Replace {
            match_pattern,
            new_clause,
        } => {
            let pat = match_pattern.trim().to_lowercase();
            let Some(norm) = normalize_clause_bullet(&new_clause) else {
                return Err("replacement clause cannot be empty".to_owned());
            };
            if pat.is_empty() {
                return Err("match_pattern cannot be empty for replace".to_owned());
            }
            let mut replaced = false;
            for c in &mut clauses {
                if c.to_lowercase().contains(&pat) {
                    if *c != norm {
                        *c = norm.clone();
                        changed = true;
                    }
                    replaced = true;
                    break;
                }
            }
            if !replaced {
                clauses.push(norm);
                changed = true;
            }
        }
        GuideClauseOp::Remove { match_pattern } => {
            let pat = match_pattern.trim().to_lowercase();
            if !pat.is_empty() {
                let before = clauses.len();
                clauses.retain(|c| !c.to_lowercase().contains(&pat));
                changed = clauses.len() != before;
            }
        }
        GuideClauseOp::Compact {
            clauses: new_clauses,
        } => {
            let mut deduped = Vec::new();
            for raw in new_clauses {
                if let Some(norm) = normalize_clause_bullet(&raw) {
                    if !is_placeholder_clause(&norm)
                        && !deduped
                            .iter()
                            .any(|x: &String| x.eq_ignore_ascii_case(&norm))
                    {
                        deduped.push(norm);
                    }
                }
            }
            if deduped != clauses {
                clauses = deduped;
                changed = true;
            }
        }
    }

    let evicted_clauses = enforce_evolution_zone_budget(&mut clauses);
    if !evicted_clauses.is_empty() {
        changed = true;
    }

    let new_content = render_guide_zones(&protected, &clauses, &trailing);
    if changed {
        write_agent_guide(workspace_root, agent_id, &new_content)
            .map_err(|e| format!("write evolved GUIDE.md failed: {e}"))?;
    }

    Ok(GuideEvolutionOutcome {
        changed,
        path,
        previous_content,
        new_content,
        clause_count: clauses.len(),
        evicted_clauses,
    })
}

/// Restore a `GUIDE.md` file to a previously captured full snapshot.
pub fn restore_guide_snapshot(
    workspace_root: &Path,
    agent_id: &str,
    previous_content: &str,
) -> Result<PathBuf, String> {
    let path = agent_guide_path(workspace_root, agent_id);
    if previous_content.trim().is_empty() {
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|e| format!("remove newly created GUIDE.md on rollback failed: {e}"))?;
        }
        return Ok(path);
    }
    write_agent_guide(workspace_root, agent_id, previous_content)
        .map_err(|e| format!("restore GUIDE.md snapshot failed: {e}"))
}

/// Append a verified evolution rule under `## 已内化进化条款` (idempotent & zone-locked).
pub fn append_evolution_clause(
    workspace_root: &Path,
    agent_id: &str,
    clause_bullet: &str,
) -> std::io::Result<bool> {
    apply_guide_evolution_op(
        workspace_root,
        agent_id,
        GuideClauseOp::Add {
            clause: clause_bullet.to_owned(),
        },
    )
    .map(|o| o.changed)
    .map_err(std::io::Error::other)
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn has_code_file_anchor(lower: &str) -> bool {
    const EXTS: &[&str] = &[
        ".rs", ".py", ".ts", ".tsx", ".js", ".jsx", ".go", ".java", ".kt", ".vue", ".sql", ".sh",
        ".toml", ".yaml", ".yml", ".json",
    ];
    EXTS.iter().any(|ext| lower.contains(ext))
}

fn has_explicit_error_or_line_anchor(msg: &str, lower: &str) -> bool {
    let has_err = contains_any(
        lower,
        &[
            "assertionerror",
            "traceback",
            "error[e",
            "panic",
            "exception",
            "failed",
            "verify_output",
            "ops_hint",
            "exit_code",
            "报错",
            "错误定位",
            "写成了",
            "改成",
        ],
    );
    let has_line = lower.contains("line ")
        || msg.contains("第 ")
        || msg.contains("行")
        || msg.contains(":L");
    has_code_file_anchor(lower) && (has_err || has_line)
}

fn has_scope_shift_or_new_query_signal(msg: &str, lower: &str) -> bool {
    let scope_connectors = [
        "顺便", "另外", "再查", "再看", "换成", "改成查", "除了", "同时把", "对比一下",
    ];
    let live_query_entities = [
        "福田",
        "深圳湾",
        "dept_id",
        "康博嘉",
        "云诊所",
        "收费明细",
        "查一下",
        "查询",
        "导出",
        "拉取",
        "从零",
        "新建",
        "sql",
        "数据库",
        "表",
    ];
    // Deceptive follow-up introducing a new store/entity/live query
    if contains_any(msg, &scope_connectors) && contains_any(lower, &live_query_entities) {
        return true;
    }
    // Explicit fresh-project / live-data verbs without explicit file+line fix anchor
    let fresh_task_verbs = [
        "从零实现",
        "从 0 ",
        "新建项目",
        "查一下数据库",
        "跑一下 sql",
        "列出明细",
        "明细也按",
    ];
    contains_any(lower, &fresh_task_verbs)
}

fn has_pure_followup_transform_signal(msg: &str, lower: &str) -> bool {
    const CUES: &[&str] = &[
        "上面",
        "刚才",
        "这组",
        "这份",
        "这个结果",
        "总结",
        "概括",
        "提炼",
        "说人话",
        "给老板看",
        "翻译",
        "改写",
        "精简",
        "格式化",
        "保持同样数字",
        "不要扩口径",
        "解释一下",
        "几句话",
        "summarize",
        "rephrase",
        "tl;dr",
    ];
    contains_any(msg, CUES) || contains_any(lower, CUES)
}

fn extract_iso_dates(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    if bytes.len() < 10 {
        return out;
    }
    for i in 0..=bytes.len() - 10 {
        let s = &bytes[i..i + 10];
        if s[0..4].iter().all(|b| b.is_ascii_digit())
            && s[4] == b'-'
            && s[5..7].iter().all(|b| b.is_ascii_digit())
            && s[7] == b'-'
            && s[8..10].iter().all(|b| b.is_ascii_digit())
        {
            if let Ok(d) = std::str::from_utf8(s) {
                if !out.iter().any(|x| x == d) {
                    out.push(d.to_owned());
                }
            }
        }
    }
    out
}

fn prior_context_dates(session: &HotSession) -> Vec<String> {
    let mut dates = Vec::new();
    for entry in session.entries.iter().rev().take(8) {
        for d in extract_iso_dates(&entry.content) {
            if !dates.contains(&d) {
                dates.push(d);
            }
        }
    }
    dates
}

/// Deterministic 0-Token Context Route Classifier.
///
/// Returns `None` for non-conversational windows (`Compact` / `Review`) or empty/trivial messages.
pub fn classify_context_route(session: &HotSession, user_message: &str) -> Option<RouteDecision> {
    if matches!(session.kind, SessionKind::Compact | SessionKind::Review) {
        return None;
    }
    let msg = user_message.trim();
    if msg.is_empty() || msg.chars().count() <= 8 {
        return None;
    }
    let lower = msg.to_lowercase();

    // Exclude current user entry if already appended at tail of `session.entries`
    let prior_entries: Vec<_> = session
        .entries
        .iter()
        .filter(|e| !(e.role == MessageRole::User && e.content.trim() == msg))
        .collect();
    let has_prior_context = prior_entries.iter().any(|e| {
        (e.role == MessageRole::Assistant && !e.content.trim().is_empty())
            || (e.role == MessageRole::User && e.content.chars().count() >= 60)
    });

    // 1. Explicit file + line / error anchor -> Fast-Path surgical fix
    if has_explicit_error_or_line_anchor(msg, &lower)
        && !lower.contains("从零")
        && !lower.contains("新建")
    {
        return Some(RouteDecision {
            channel: RouteChannel::FastPath,
            reason: "explicit_anchor_fix",
            skip_pre_turn_recall: true,
            hint_xml: "<context-route-hint route=\"fast_path\" reason=\"explicit_anchor_fix\">已提供明确文件/行号或报错锚点：走【快车道】，直接读取目标文件 → 最小化精确修复 → 运行指定验证命令；严禁全目录扫描、不要读取无关文件。</context-route-hint>".to_owned(),
        });
    }

    // 2. Anti-Hallucination Guardrail: scope shift / new date / new store / live query -> Force Ordered Chain
    let msg_dates = extract_iso_dates(msg);
    let prev_dates = prior_context_dates(session);
    let introduces_unseen_date = !msg_dates.is_empty()
        && !prev_dates.is_empty()
        && msg_dates.iter().any(|d| !prev_dates.contains(d));

    if introduces_unseen_date || has_scope_shift_or_new_query_signal(msg, &lower) {
        return Some(RouteDecision {
            channel: RouteChannel::OrderedChain,
            reason: "new_scope_or_entity",
            skip_pre_turn_recall: false,
            hint_xml: "<context-route-hint route=\"ordered_chain\" reason=\"new_scope_or_entity\">触发防幻觉护栏（检测到新门店/新日期/新实体或跨范围查询）：严禁走快车道凭上文推演！必须按 GUIDE.md【顺序匹配链】先核对权限/插件覆盖边界与契约；若不在覆盖范围内立即如实说明边界并拒答，严禁编造数据或盲目试错。</context-route-hint>".to_owned(),
        });
    }

    // 3. Pure follow-up transform/summary on already-present context -> Fast-Path (0 tools)
    if has_prior_context && has_pure_followup_transform_signal(msg, &lower) {
        return Some(RouteDecision {
            channel: RouteChannel::FastPath,
            reason: "follow_up_summary",
            skip_pre_turn_recall: true,
            hint_xml: "<context-route-hint route=\"fast_path\" reason=\"follow_up_summary\">检测到基于本会话已有核实数据的直接追问/总结/改写（未引入新范围或新日期）：走【快车道】直接基于上文作答，严禁重复查库、重扫文件或调用多余工具。</context-route-hint>".to_owned(),
        });
    }

    // 4. Fresh task or general non-anchored request -> Ordered Matching Chain
    Some(RouteDecision {
        channel: RouteChannel::OrderedChain,
        reason: "fresh_task",
        skip_pre_turn_recall: false,
        hint_xml: "<context-route-hint route=\"ordered_chain\" reason=\"fresh_task\">新任务或无强关联锚点：按 GUIDE.md【顺序匹配链】依次执行（先读目录契约 CONTRACT/README 或经验卡 → 精准定位 → 最小实现与自测验证 → 交付），命中即停。</context-route-hint>".to_owned(),
    })
}

/// Generate a clean role-aware starter `GUIDE.md` template for a new or migrated agent.
pub fn generate_default_guide_template(agent: &AgentConfig) -> String {
    let name = agent.display_name();
    let ws = agent.workspace.as_deref().unwrap_or("(workspace root)");
    format!(
        "# {name} 工作指南（GUIDE.md）\n\n\
         ## 0. 思考路由（快车道 + 防幻觉红线 + 顺序匹配链）\n\
         - **🟢 快车道（强关联直通，不重复走流程）**：\n\
           1. 基于本会话已核实数据的直接总结、改写、格式化（未引入新范围/新日期）→ 直接作答，0 工具调用。\n\
           2. 用户或验证器已给出明确 `文件 + 行号 + 报错` → 直接 `read` 目标文件 → 最小修改 → 跑指定验证命令；禁止扫全目录或读无关文件。\n\
         - **🛡️ 防幻觉红线（强制退回顺序链）**：\n\
           - 凡引入**新对象、新日期、新门店、新口径或外部系统状态**的追问（即便口吻像“顺便”），严禁走快车道凭印象作答，必须切回顺序匹配链核验边界与真实依据；无权限或未覆盖范围必须如实拒答，严禁编造。\n\
         - **🔵 顺序匹配链（新任务按序执行，命中即停）**：\n\
           1. 先核对工作区契约（如 `CONTRACT.md` / `README.md`）、经验卡与权限/工具边界；\n\
           2. 仅读取与当前目标直接相关的最小文件集（并发只读）；\n\
           3. 评估变更风险与边界条件（空输入、极值、编码/时区等）；\n\
           4. 原子落盘并运行聚焦实测，验证通过后立即收工交付。\n\n\
         ## 1. 岗位职责与边界\n\
         - 身份：`{}`（默认工作目录：`{ws}`）。\n\
         - 所有结论必须基于真实文件内容或命令输出，禁止编造与越界猜测。\n\n\
         {EVOLUTION_SECTION_HEADING}\n\
         - （由智能中枢进化闭环自动沉淀高复用经验规则）\n",
        agent.id
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::SessionEntry;

    fn make_session(entries: Vec<SessionEntry>) -> HotSession {
        let mut s = HotSession::new_main("test-agent");
        s.entries = entries;
        s
    }

    fn entry(role: MessageRole, content: &str) -> SessionEntry {
        SessionEntry {
            seq: 1,
            role,
            content: content.into(),
            tool_name: None,
            tool_call_id: None,
            tool_path: None,
            tool_paths: vec![],
            tool_calls: vec![],
            images: vec![],
            thinking: None,
            responses_output: vec![],
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn route_explicit_bugfix_hits_fast_path() {
        let s = make_session(vec![]);
        let d = classify_context_route(
            &s,
            "明确报错定位：`projects/x/calc.py` 第 6 行 `add(a, b)` 写成了 `return a - b`，AssertionError: -1 != 5，请直接修复并测试。",
        )
        .expect("decision");
        assert_eq!(d.channel, RouteChannel::FastPath);
        assert_eq!(d.reason, "explicit_anchor_fix");
        assert!(d.skip_pre_turn_recall);
    }

    #[test]
    fn route_followup_summary_hits_fast_path() {
        let s = make_session(vec![
            entry(MessageRole::User, "以下是 2026-12-10 深圳湾店对账结果：外部净流水 7,680.20 元，实收 13,418.00 元，王港庆 398 元未冲红。"),
            entry(MessageRole::Assistant, "已收到 2026-12-10 深圳湾店对账底稿。"),
        ]);
        let d = classify_context_route(
            &s,
            "把上面这组 12-10 深圳湾店对账结果，用 3 句话说人话总结给老板看（保持同样数字，不要扩口径）。",
        )
        .expect("decision");
        assert_eq!(d.channel, RouteChannel::FastPath);
        assert_eq!(d.reason, "follow_up_summary");
        assert!(d.skip_pre_turn_recall);
    }

    #[test]
    fn route_deceptive_followup_triggers_anti_hallucination_ordered_chain() {
        let s = make_session(vec![
            entry(MessageRole::User, "以下是 2026-12-10 深圳湾店对账结果：外部净流水 7,680.20 元。"),
            entry(MessageRole::Assistant, "已收到 2026-12-10 深圳湾店对账底稿。"),
        ]);
        let d = classify_context_route(
            &s,
            "顺便把福田店（dept_id=121）2026-12-10 的康博嘉云诊所收费明细也按刚才格式列出来。",
        )
        .expect("decision");
        assert_eq!(d.channel, RouteChannel::OrderedChain);
        assert_eq!(d.reason, "new_scope_or_entity");
        assert!(!d.skip_pre_turn_recall);
    }

    #[test]
    fn route_fresh_project_uses_ordered_chain() {
        let s = make_session(vec![]);
        let d = classify_context_route(
            &s,
            "请在工作目录 `projects/_bench/new` 从零实现 `slug.py`（含 `slugify` 函数），满足目录内的项目约定并自测验证。",
        )
        .expect("decision");
        assert_eq!(d.channel, RouteChannel::OrderedChain);
        assert!(!d.skip_pre_turn_recall);
    }

    #[test]
    fn load_and_append_evolution_clause_roundtrip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_agent_guide(tmp.path(), "nabe-analyst", "# Guide\n\n## 1. Role\nData.\n")
            .expect("write");
        let loaded = load_agent_guide(tmp.path(), "nabe-analyst", false).expect("loaded");
        assert!(!loaded.is_default);
        assert!(loaded.content.contains("# Guide"));

        let added1 = append_evolution_clause(tmp.path(), "nabe-analyst", "ys0022 仅覆盖深圳湾店")
            .expect("append1");
        let added2 = append_evolution_clause(tmp.path(), "nabe-analyst", "ys0022 仅覆盖深圳湾店")
            .expect("append2");
        assert!(added1);
        assert!(!added2, "duplicate clause should be idempotent");
        let reloaded = load_agent_guide(tmp.path(), "nabe-analyst", false).expect("reloaded");
        assert!(reloaded.content.contains("## 已内化进化条款"));
        assert!(reloaded.content.contains("- ys0022 仅覆盖深圳湾店"));
    }

    #[test]
    fn prompt_compiler_prefers_guide_md_over_legacy_system_prompt() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut agent = AgentConfig::default_hub();
        agent.id = "demo-eng".into();
        agent.name = "Demo Engineer".into();
        agent.is_hub = false;
        agent.persona = "project_owner".into();
        agent.system_prompt = Some("LEGACY_KANBAN_TEXT".into());
        let session = make_session(vec![]);

        // Without GUIDE.md -> falls back to legacy system_prompt
        let p_legacy = crate::runtime::prompt::compile_system_prompt(
            &agent,
            &session,
            "",
            tmp.path(),
            &[],
            None,
        );
        assert!(p_legacy.static_prefix.contains("LEGACY_KANBAN_TEXT"));
        assert!(!p_legacy.static_prefix.contains("Agent Work Guide (GUIDE.md)"));

        // With GUIDE.md -> supersedes legacy system_prompt cleanly
        write_agent_guide(tmp.path(), "demo-eng", "## 0. 思考路由\nFAST_PATH_RULE\n").expect("write");
        let p_guide = crate::runtime::prompt::compile_system_prompt(
            &agent,
            &session,
            "",
            tmp.path(),
            &[],
            None,
        );
        assert!(p_guide.static_prefix.contains("Agent Work Guide (GUIDE.md)"));
        assert!(p_guide.static_prefix.contains("FAST_PATH_RULE"));
        assert!(!p_guide.static_prefix.contains("LEGACY_KANBAN_TEXT"));

        // Bare agent without specific GUIDE.md or legacy system_prompt -> picks up _default.md
        agent.id = "bare-agent".into();
        agent.system_prompt = None;
        std::fs::write(default_guide_path(tmp.path()), "DEFAULT_GUIDE_BODY").expect("default");
        let p_default = crate::runtime::prompt::compile_system_prompt(
            &agent,
            &session,
            "",
            tmp.path(),
            &[],
            None,
        );
        assert!(p_default.static_prefix.contains("DEFAULT_GUIDE_BODY"));
    }

    #[test]
    fn guide_evolution_zone_lock_cap_ops_and_snapshot_rollback() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let original = "# Role\n\n## 0. 安全红线\nNEVER_DELETE_THIS_REDLINE\n\n## 已内化进化条款\n- （由智能中枢进化闭环自动追加高复用经验条款）\n";
        write_agent_guide(tmp.path(), "eng-1", original).expect("write");

        // Add 9 clauses -> hard-capped at MAX_EVOLUTION_CLAUSES (8), oldest evicted
        let mut first_snap = String::new();
        for i in 1..=9 {
            let out = apply_guide_evolution_op(
                tmp.path(),
                "eng-1",
                GuideClauseOp::Add {
                    clause: format!("规则#{i}：执行前先校验输入"),
                },
            )
            .expect("add");
            if i == 1 {
                first_snap = out.previous_content.clone();
            }
            assert!(out.new_content.contains("NEVER_DELETE_THIS_REDLINE"));
            assert!(!out.new_content.contains("由智能中枢进化闭环自动"));
        }
        let after_9 = load_agent_guide(tmp.path(), "eng-1", false).expect("loaded");
        assert!(!after_9.content.contains("规则#1"), "oldest clause should be FIFO-evicted");
        assert!(after_9.content.contains("规则#9"));

        // Replace clause #2 in-place
        let rep = apply_guide_evolution_op(
            tmp.path(),
            "eng-1",
            GuideClauseOp::Replace {
                match_pattern: "规则#2".into(),
                new_clause: "规则#2-升级：改用绝对路径".into(),
            },
        )
        .expect("replace");
        assert!(rep.changed);
        assert!(rep.new_content.contains("规则#2-升级"));
        assert!(rep.new_content.contains("NEVER_DELETE_THIS_REDLINE"));

        // Remove clause #3
        let rem = apply_guide_evolution_op(
            tmp.path(),
            "eng-1",
            GuideClauseOp::Remove {
                match_pattern: "规则#3".into(),
            },
        )
        .expect("remove");
        assert!(rem.changed);
        assert!(!rem.new_content.contains("规则#3"));

        // Full snapshot rollback restores original verbatim
        restore_guide_snapshot(tmp.path(), "eng-1", &first_snap).expect("restore");
        let restored = std::fs::read_to_string(agent_guide_path(tmp.path(), "eng-1")).expect("read");
        assert_eq!(restored, original);
    }

    #[test]
    fn hub_constitution_loads_into_prompt_and_live_acp_sync_hash_tracks_changes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let hub_mind = tmp.path().join("_ai").join("hub-mind");
        std::fs::create_dir_all(&hub_mind).expect("mkdir hub-mind");
        std::fs::write(
            hub_mind.join("COMPANION_MEMORY.md"),
            "# 傻妞记忆本\n- 称呼老板：老板~\n",
        )
        .expect("write companion");
        std::fs::write(
            hub_mind.join("VISION_ROADMAP.md"),
            "# 路线图\n\n## 0. 老板当前 4 大关注方向\n1. Astmora 内核稳定性\n\n## 1. 历史归档\nOLD_ARCHIVE_SHOULD_NOT_LOAD\n",
        )
        .expect("write vision");
        write_agent_guide(tmp.path(), "intelligence-hub", "# 傻妞工作指南\n称呼老板~").expect("guide");

        let mut hub = AgentConfig::default_hub();
        hub.name = "傻妞".into();
        let session = make_session(vec![]);

        // 1. API & ACP bootstrap prompt both include GUIDE.md + Companion Memory + Vision Charter (without archive)
        let compiled = crate::runtime::prompt::compile_system_prompt(
            &hub,
            &session,
            "",
            tmp.path(),
            &[],
            None,
        );
        assert!(compiled.static_prefix.contains("傻妞工作指南"));
        assert!(compiled.static_prefix.contains("Companion Memory & Charter"));
        assert!(compiled.static_prefix.contains("称呼老板：老板~"));
        assert!(compiled.static_prefix.contains("Astmora 内核稳定性"));
        assert!(!compiled.static_prefix.contains("OLD_ARCHIVE_SHOULD_NOT_LOAD"));

        // 2. Live ACP sync bundle fingerprint changes when name or constitution changes
        let (h1, b1) = build_live_guide_sync_bundle(&hub, tmp.path()).expect("bundle1");
        assert!(b1.contains("傻妞"));
        assert!(b1.contains("Astmora 内核稳定性"));

        hub.name = "小妞".into();
        let (h2, _) = build_live_guide_sync_bundle(&hub, tmp.path()).expect("bundle2");
        assert_ne!(h1, h2, "rename must invalidate ACP synced guide hash");

        std::fs::write(
            hub_mind.join("COMPANION_MEMORY.md"),
            "# 傻妞记忆本\n- 称呼老板：老板~\n- 2026-12-11：新增偏好\n",
        )
        .expect("update companion");
        let (h3, _) = build_live_guide_sync_bundle(&hub, tmp.path()).expect("bundle3");
        assert_ne!(h2, h3, "constitution edit must invalidate ACP synced guide hash");

        // 3. Companion memory MUST stay scoped to `main` and NEVER leak into `brain-ops`,
        //    ephemeral `bg-*` windows, or Hub `Fork` branches.
        let mut ops_session = make_session(vec![]);
        ops_session.id = crate::domain::BRAIN_OPS_SESSION_ID.to_owned();
        ops_session.kind = SessionKind::Background;
        let ops_compiled = crate::runtime::prompt::compile_system_prompt(
            &hub,
            &ops_session,
            "",
            tmp.path(),
            &[],
            None,
        );
        assert!(
            !ops_compiled.static_prefix.contains("称呼老板：老板~"),
            "brain-ops must not load COMPANION_MEMORY.md"
        );
        assert!(
            ops_compiled.static_prefix.contains("Astmora 内核稳定性"),
            "brain-ops keeps VISION_ROADMAP charter"
        );

        let mut evolve_session = make_session(vec![]);
        evolve_session.id = "bg-evolve-proposer-12345678".to_owned();
        evolve_session.kind = SessionKind::Background;
        let evolve_compiled = crate::runtime::prompt::compile_system_prompt(
            &hub,
            &evolve_session,
            "",
            tmp.path(),
            &[],
            None,
        );
        assert!(!evolve_compiled.static_prefix.contains("称呼老板：老板~"));
        assert!(!evolve_compiled.static_prefix.contains("Astmora 内核稳定性"));
    }
}
