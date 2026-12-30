use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

pub const CANONICAL_MIND_FILES: &[(&str, &str)] = &[
    (
        "VISION_ROADMAP.md",
        "# 智能中枢 · 长期规划与未来推演（VISION_ROADMAP）\n\n\
         > 定位：Astmora 全局北极星愿景、跨项目长期演进路线、技术趋势推演与未来能力蓝图真源。\n\n\
         ## 1. 北极星目标与长期演进阶段\n\
         - **Now（当前焦点）**：夯实多端自治闭环、清零系统漏洞与摩擦事件、完善项目级与专家级自驱能力。\n\
         - **Next（近期跃迁）**：跨项目资源统筹、自适应模型路由与能力市场持续补全。\n\
         - **Later（远景演化）**：多设备无感数字组织、前瞻式能力孵化与高度可信的自修复内核。\n\n\
         ## 2. 跨项目统筹与战略推演\n\
         - 待中枢根据全局态势巡检持续推演更新。\n\n\
         ## 3. 架构演进与人类审批红线事项\n\
         - 涉及生产环境晋升（`promote-prod`）、外部发布（`git push`）或方向性重大重构，统一在此列明并升级人类拍板。\n",
    ),
    (
        "EXECUTION_PLAN.md",
        "# 智能中枢 · 短期计划与缺陷清零作战板（EXECUTION_PLAN）\n\n\
         > 定位：跨项目当前活跃波次、P0/P1 缺陷清零进度、阻塞排查与角色/项目调度安排。\n\n\
         ## 1. 当前波次目标与泳道调度\n\
         - 待中枢巡检后按在途任务与阻塞风险动态刷新。\n\n\
         ## 2. 已知 Bug 与系统性卡点追踪\n\
         - 暂无记录，自愈/战术巡检后自动归档。\n\n\
         ## 3. 下一波优先推进事项\n\
         - 优先保障活跃项目负责人与体验官配齐、扫清超时/熔断与高摩擦痛点。\n",
    ),
    (
        "EXPLORATION_LAB.md",
        "# 智能中枢 · 前沿探索与能力孵化日志（EXPLORATION_LAB）\n\n\
         > 定位：记录联网调研、开源生态采风、新 MCP / 插件 / 技能孵化实验与未来可能性的推演验证。\n\n\
         ## 1. 候选技术方向与能力缺口雷达\n\
         - 关注多端自动化、代码质量守卫、知识蒸馏与低成本推理路由等高价值方向。\n\n\
         ## 2. 实验与实弹验收记录\n\
         - 记录每次探索假设、验证手段、实测结果与是否晋升为正式插件 / 技能 / 蓝图。\n",
    ),
    (
        "REFLECTION_LOG.md",
        "# 智能中枢 · 反思自省与自我迭代账本（REFLECTION_LOG）\n\n\
         > 定位：中枢对自身代决准确率、超时归因、工具摩擦、自进化效果与自我改进动作的持续复盘。\n\n\
         ## 复盘准则\n\
         1. 每次后台分诊超时、误判或升级延迟，必须追查根因并提出具体改进措施；\n\
         2. 发现系统级缺陷时立即向对应项目提报结构化 Bug 任务或调整策略参数；\n\
         3. 提炼可复用的判断偏好写入热记忆，并通过 Autonomy v3 进化闭环（`hub_evolve` / `GUIDE.md`）固化。\n",
    ),
];

pub const COMPANION_MEMORY_FILE: &str = "COMPANION_MEMORY.md";
const PROJECT_DOC_WHITELIST: &[&str] = &["ROADMAP.md", "PLAN.md", "PROJECT.md", "README.md"];
const MAX_MIND_FILE_BYTES: usize = 512 * 1024;
const DEFAULT_READ_MAX_CHARS: usize = 16_000;
const MAX_COMPANION_MEMORY_CHARS: usize = 3_000;
const MAX_VISION_CHARTER_CHARS: usize = 1_800;

fn truncate_constitution_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}\n...(truncated at {max_chars} chars)")
    } else {
        head
    }
}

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
    truncate_constitution_chars(slice, MAX_VISION_CHARTER_CHARS)
}

/// Scoped Hub living constitution loader (`_ai/hub-mind/`):
/// - `brain-ops` (Single True Brain) and `main` (`SessionKind::Main`): load BOTH
///   `COMPANION_MEMORY.md` and `VISION_ROADMAP.md` Charter so the Single True Brain carries
///   the owner's full relationship memory, preferences, and strategic constitution.
/// - All other hub sessions (`Fork`, `bg-*`, `Compact`, `Review`): return `None`.
pub fn load_hub_constitution_for_session(
    workspace_root: &Path,
    session_id: &str,
    session_kind: astmora_core::domain::SessionKind,
) -> Option<astmora_core::runtime::SessionConstitution> {
    let is_main = session_kind == astmora_core::domain::SessionKind::Main
        && session_id == astmora_core::domain::MAIN_SESSION_ID;
    let is_ops_brain = astmora_core::domain::is_hub_mind_session_id(session_id)
        || astmora_core::domain::is_live_branch_session_id(session_id);
    if !is_main && !is_ops_brain {
        return None;
    }
    let dir = mind_dir(workspace_root);
    let mut sections = Vec::new();
    if let Ok(raw) = std::fs::read_to_string(dir.join(COMPANION_MEMORY_FILE)) {
        let t = raw.trim();
        if !t.is_empty() {
            sections.push(truncate_constitution_chars(t, MAX_COMPANION_MEMORY_CHARS));
        }
    }
    if let Ok(raw) = std::fs::read_to_string(dir.join("VISION_ROADMAP.md")) {
        let charter = extract_vision_charter_section(&raw);
        if !charter.is_empty() {
            sections.push(charter);
        }
    }
    if sections.is_empty() {
        return None;
    }
    let heading = "## Companion Memory & Charter (陪伴记忆与战略宪章)";
    Some(astmora_core::runtime::SessionConstitution {
        heading: heading.to_owned(),
        content: sections.join("\n\n---\n\n"),
    })
}

pub fn mind_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join("_ai").join("hub-mind")
}

pub fn companion_memory_path(workspace_root: &Path) -> PathBuf {
    mind_dir(workspace_root).join(COMPANION_MEMORY_FILE)
}

/// Ensures `_ai/hub-mind/` exists and seeds missing canonical documents without overwriting any
/// existing content. Returns the list of newly created file names.
pub fn ensure_mind_bootstrapped(workspace_root: &Path) -> Result<Vec<String>, String> {
    let dir = mind_dir(workspace_root);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("create hub-mind dir '{}': {e}", dir.display()))?;
    let mut created = Vec::new();
    for (name, template) in CANONICAL_MIND_FILES {
        let path = dir.join(name);
        if !path.exists() {
            std::fs::write(&path, template)
                .map_err(|e| format!("seed hub-mind file '{}': {e}", path.display()))?;
            created.push((*name).to_owned());
        }
    }
    Ok(created)
}

fn validate_single_md_filename(file: &str) -> Result<String, String> {
    let trimmed = file.trim();
    if trimmed.is_empty() {
        return Err("file name must not be empty".to_owned());
    }
    if trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(format!("invalid hub-mind file name '{trimmed}'"));
    }
    if !trimmed.ends_with(".md") {
        return Err(format!(
            "hub-mind file '{trimmed}' must have a .md extension"
        ));
    }
    if trimmed.starts_with('.') || trimmed.len() > 120 {
        return Err(format!("invalid hub-mind file name '{trimmed}'"));
    }
    Ok(trimmed.to_owned())
}

fn resolve_mind_file(workspace_root: &Path, file: &str) -> Result<PathBuf, String> {
    let name = validate_single_md_filename(file)?;
    Ok(mind_dir(workspace_root).join(name))
}

fn is_canonical_mind_file(name: &str) -> bool {
    CANONICAL_MIND_FILES.iter().any(|(c, _)| *c == name)
}

fn clip_text(raw: &str, max_chars: usize) -> (String, bool) {
    let limit = if max_chars == 0 {
        DEFAULT_READ_MAX_CHARS
    } else {
        max_chars.clamp(256, MAX_MIND_FILE_BYTES)
    };
    let total_chars = raw.chars().count();
    if total_chars <= limit {
        return (raw.to_owned(), false);
    }
    let clipped: String = raw.chars().take(limit).collect();
    (clipped, true)
}

pub fn list_mind_files(workspace_root: &Path) -> Result<Vec<Value>, String> {
    let _ = ensure_mind_bootstrapped(workspace_root)?;
    let dir = mind_dir(workspace_root);
    let mut entries = Vec::new();
    let rd = std::fs::read_dir(&dir)
        .map_err(|e| format!("read hub-mind dir '{}': {e}", dir.display()))?;
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.ends_with(".md") {
            continue;
        }
        let meta = entry.metadata().ok();
        let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let updated_at = meta
            .and_then(|m| m.modified().ok())
            .map(|t| DateTime::<Utc>::from(t).to_rfc3339())
            .unwrap_or_default();
        entries.push(json!({
            "name": name,
            "size_bytes": size_bytes,
            "updated_at": updated_at,
            "canonical": is_canonical_mind_file(name),
        }));
    }
    entries.sort_by(|a, b| {
        let ac = a["canonical"].as_bool().unwrap_or(false);
        let bc = b["canonical"].as_bool().unwrap_or(false);
        bc.cmp(&ac).then_with(|| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .cmp(b["name"].as_str().unwrap_or(""))
        })
    });
    Ok(entries)
}

pub fn read_mind_file(
    workspace_root: &Path,
    file: &str,
    max_chars: usize,
) -> Result<Value, String> {
    let _ = ensure_mind_bootstrapped(workspace_root)?;
    let path = resolve_mind_file(workspace_root, file)?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(file)
        .to_owned();
    if !path.is_file() {
        return Err(format!("hub-mind file '{name}' does not exist"));
    }
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("read hub-mind file '{}': {e}", path.display()))?;
    let total_bytes = raw.len();
    let total_lines = raw.lines().count();
    let (content, truncated) = clip_text(&raw, max_chars);
    Ok(json!({
        "file": name,
        "canonical": is_canonical_mind_file(&name),
        "size_bytes": total_bytes,
        "total_lines": total_lines,
        "truncated": truncated,
        "content": content,
    }))
}

pub fn write_mind_file(workspace_root: &Path, file: &str, content: &str) -> Result<Value, String> {
    let _ = ensure_mind_bootstrapped(workspace_root)?;
    if content.len() > MAX_MIND_FILE_BYTES {
        return Err(format!(
            "hub-mind content exceeds {} bytes limit",
            MAX_MIND_FILE_BYTES
        ));
    }
    let path = resolve_mind_file(workspace_root, file)?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(file)
        .to_owned();
    std::fs::write(&path, content)
        .map_err(|e| format!("write hub-mind file '{}': {e}", path.display()))?;
    Ok(json!({
        "file": name,
        "canonical": is_canonical_mind_file(&name),
        "size_bytes": content.len(),
        "total_lines": content.lines().count(),
    }))
}

pub fn append_mind_file(workspace_root: &Path, file: &str, section: &str) -> Result<Value, String> {
    let _ = ensure_mind_bootstrapped(workspace_root)?;
    let trimmed = section.trim();
    if trimmed.is_empty() {
        return Err("append section must not be empty".to_owned());
    }
    let path = resolve_mind_file(workspace_root, file)?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(file)
        .to_owned();
    let mut existing = if path.is_file() {
        std::fs::read_to_string(&path)
            .map_err(|e| format!("read hub-mind file '{}': {e}", path.display()))?
    } else {
        String::new()
    };
    if !existing.is_empty() && !existing.ends_with('\n') {
        existing.push('\n');
    }
    if !existing.is_empty() && !existing.ends_with("\n\n") {
        existing.push('\n');
    }
    existing.push_str(trimmed);
    existing.push('\n');
    if existing.len() > MAX_MIND_FILE_BYTES {
        return Err(format!(
            "hub-mind file '{name}' after append exceeds {} bytes limit",
            MAX_MIND_FILE_BYTES
        ));
    }
    std::fs::write(&path, &existing)
        .map_err(|e| format!("write hub-mind file '{}': {e}", path.display()))?;
    Ok(json!({
        "file": name,
        "canonical": is_canonical_mind_file(&name),
        "size_bytes": existing.len(),
        "total_lines": existing.lines().count(),
    }))
}

pub fn read_project_doc(
    workspace_root: &Path,
    project_slug: &str,
    file: &str,
    max_chars: usize,
) -> Result<Value, String> {
    let slug = project_slug
        .trim()
        .trim_start_matches("projects/")
        .trim_end_matches(['/', '\\']);
    if slug.is_empty()
        || slug.contains('\0')
        || slug.contains('/')
        || slug.contains('\\')
        || slug.contains("..")
        || slug.starts_with('.')
    {
        return Err(format!("invalid project_slug '{project_slug}'"));
    }
    let doc_name = file.trim();
    if !PROJECT_DOC_WHITELIST.contains(&doc_name) {
        return Err(format!(
            "project doc '{doc_name}' is not in whitelist ({})",
            PROJECT_DOC_WHITELIST.join(", ")
        ));
    }
    let proj_dir = workspace_root.join("projects").join(slug);
    let path = proj_dir.join(doc_name);
    if !path.is_file() {
        return Ok(json!({
            "project_slug": slug,
            "file": doc_name,
            "exists": false,
            "content": "",
        }));
    }
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("read project doc '{}': {e}", path.display()))?;
    let (content, truncated) = clip_text(&raw, max_chars);
    Ok(json!({
        "project_slug": slug,
        "file": doc_name,
        "exists": true,
        "size_bytes": raw.len(),
        "total_lines": raw.lines().count(),
        "truncated": truncated,
        "content": content,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn bootstraps_canonical_mind_files_idempotently() {
        let dir = tempdir().unwrap();
        let created1 = ensure_mind_bootstrapped(dir.path()).unwrap();
        assert_eq!(created1.len(), CANONICAL_MIND_FILES.len());

        let vision_path = mind_dir(dir.path()).join("VISION_ROADMAP.md");
        std::fs::write(&vision_path, "# Custom Vision\nkeep me").unwrap();

        let created2 = ensure_mind_bootstrapped(dir.path()).unwrap();
        assert!(created2.is_empty());
        assert_eq!(
            std::fs::read_to_string(&vision_path).unwrap(),
            "# Custom Vision\nkeep me"
        );
    }

    #[test]
    fn rejects_path_traversal_and_non_markdown_files() {
        let dir = tempdir().unwrap();
        for bad in [
            "../secret.md",
            "sub/a.md",
            "a\\b.md",
            "notes.txt",
            ".hidden.md",
            "",
        ] {
            assert!(
                read_mind_file(dir.path(), bad, 0).is_err(),
                "read must reject {bad:?}"
            );
            assert!(
                write_mind_file(dir.path(), bad, "hi").is_err(),
                "write must reject {bad:?}"
            );
        }
        assert!(read_project_doc(dir.path(), "../etc", "ROADMAP.md", 0).is_err());
        assert!(read_project_doc(dir.path(), "astmora", "Cargo.toml", 0).is_err());
    }

    #[test]
    fn supports_write_append_read_list_and_project_doc() {
        let dir = tempdir().unwrap();
        let wrote = write_mind_file(dir.path(), "EXECUTION_PLAN.md", "# Plan\n- item 1\n").unwrap();
        assert_eq!(wrote["file"], "EXECUTION_PLAN.md");
        assert_eq!(wrote["canonical"], true);

        let appended =
            append_mind_file(dir.path(), "EXECUTION_PLAN.md", "## Update\n- item 2").unwrap();
        assert_eq!(appended["file"], "EXECUTION_PLAN.md");

        let read = read_mind_file(dir.path(), "EXECUTION_PLAN.md", 1000).unwrap();
        let text = read["content"].as_str().unwrap();
        assert!(text.contains("- item 1"));
        assert!(text.contains("- item 2"));

        let list = list_mind_files(dir.path()).unwrap();
        assert!(list.iter().any(|v| v["name"] == "VISION_ROADMAP.md"));
        assert!(list.iter().any(|v| v["name"] == "REFLECTION_LOG.md"));

        let proj_dir = dir.path().join("projects").join("astmora");
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::write(proj_dir.join("ROADMAP.md"), "# Roadmap\nM3 active").unwrap();
        let doc = read_project_doc(dir.path(), "projects/astmora", "ROADMAP.md", 1000).unwrap();
        assert_eq!(doc["exists"], true);
        assert!(doc["content"].as_str().unwrap().contains("M3 active"));

        let missing_doc = read_project_doc(dir.path(), "astmora", "PLAN.md", 1000).unwrap();
        assert_eq!(missing_doc["exists"], false);
    }

    #[test]
    fn hub_constitution_scopes_companion_memory_to_main_and_charter_to_ops_brain() {
        use astmora_core::domain::{SessionKind, BRAIN_OPS_SESSION_ID, MAIN_SESSION_ID};
        let dir = tempdir().unwrap();
        let hub_mind = mind_dir(dir.path());
        std::fs::create_dir_all(&hub_mind).unwrap();
        std::fs::write(
            hub_mind.join(COMPANION_MEMORY_FILE),
            "# 陪伴记忆本\n- 称呼老板：老板~\n",
        )
        .unwrap();
        std::fs::write(
            hub_mind.join("VISION_ROADMAP.md"),
            "# 路线图\n\n## 0. 核心方向\n1. Astmora 内核稳定性\n\n## 1. 历史归档\nOLD_ARCHIVE_SHOULD_NOT_LOAD\n",
        )
        .unwrap();

        let main_c =
            load_hub_constitution_for_session(dir.path(), MAIN_SESSION_ID, SessionKind::Main)
                .expect("main constitution");
        assert!(main_c.heading.contains("Companion Memory & Charter"));
        assert!(main_c.content.contains("称呼老板：老板~"));
        assert!(main_c.content.contains("Astmora 内核稳定性"));
        assert!(!main_c.content.contains("OLD_ARCHIVE_SHOULD_NOT_LOAD"));

        let ops_c = load_hub_constitution_for_session(
            dir.path(),
            BRAIN_OPS_SESSION_ID,
            SessionKind::Background,
        )
        .expect("Single True Brain (brain-ops) constitution");
        assert!(ops_c.heading.contains("Companion Memory & Charter"));
        assert!(
            ops_c.content.contains("称呼老板：老板~"),
            "Single-Brain v5: brain-ops must carry owner companion memory"
        );
        assert!(ops_c.content.contains("Astmora 内核稳定性"));
        assert!(!ops_c.content.contains("OLD_ARCHIVE_SHOULD_NOT_LOAD"));

        assert!(load_hub_constitution_for_session(
            dir.path(),
            "bg-worker-patrol-1234abcd",
            SessionKind::Background,
        )
        .is_none());
        assert!(load_hub_constitution_for_session(
            dir.path(),
            "bg-evolve-proposer-1234",
            SessionKind::Background,
        )
        .is_none());
    }
}
