use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use astmora_core::domain::{atomic_write_bytes, default_vault_dir, read_vault_path_config};

/// Resolve the unified human-owned `vault/` root directory.
/// Matches `DataPaths::vault_dir()`:
/// 1. `ASTMORA_VAULT_DIR` env override (when set & non-empty)
/// 2. `<data_dir>/vault-config.json` `vault_dir` (when configured in Settings)
/// 3. `<workspace>/vault` when `data_dir` ends with `.data`
/// 4. `<data_dir>/vault` fallback (keeps isolated test tempdirs self-contained).
pub fn resolve_vault_root(data_dir: &Path) -> PathBuf {
    if let Ok(raw) = std::env::var("ASTMORA_VAULT_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let cfg = read_vault_path_config(data_dir);
    if let Some(raw) = cfg.vault_dir {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    default_vault_dir(data_dir)
}

/// Detect whether `path` resides on a FUSE / cloud-drive / network filesystem where kernel
/// `inotify` events are typically unreliable or absent (e.g. `rclone mount`, WebDAV, SMB, NFS).
pub fn detect_network_filesystem(path: &Path) -> (bool, Option<String>) {
    #[cfg(target_os = "linux")]
    {
        // Walk up to the closest existing ancestor so canonicalize works even before creation.
        let mut probe = path.to_path_buf();
        while !probe.exists() {
            let Some(parent) = probe.parent() else { break };
            if parent == probe {
                break;
            }
            probe = parent.to_path_buf();
        }
        let target = std::fs::canonicalize(&probe).unwrap_or(probe);
        let target_str = target.to_string_lossy();
        let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
            return (false, None);
        };
        let mut best_len = 0usize;
        let mut best_fstype: Option<String> = None;
        for line in mounts.lines() {
            let mut parts = line.split_whitespace();
            let _dev = parts.next();
            let Some(mount_raw) = parts.next() else {
                continue;
            };
            let Some(fstype) = parts.next() else {
                continue;
            };
            let mount = mount_raw.replace("\\040", " ");
            let matches = if mount == "/" {
                target_str.starts_with('/')
            } else {
                target_str == mount || target_str.starts_with(&format!("{mount}/"))
            };
            if matches && mount.len() >= best_len {
                best_len = mount.len();
                best_fstype = Some(fstype.to_owned());
            }
        }
        let is_net = best_fstype.as_deref().is_some_and(|ft| {
            let low = ft.to_ascii_lowercase();
            low.starts_with("fuse")
                || low.contains("rclone")
                || low.contains("davfs")
                || low.contains("sshfs")
                || low == "cifs"
                || low == "smb3"
                || low == "smbfs"
                || low == "nfs"
                || low == "nfs4"
                || low == "9p"
                || low == "virtiofs"
        });
        (is_net, best_fstype)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        (false, None)
    }
}

/// Resolve the effective lightweight mtime-poll interval in seconds (`0` = disabled).
pub fn effective_poll_interval_secs(data_dir: &Path, vault_root: &Path) -> u64 {
    let cfg = read_vault_path_config(data_dir);
    match cfg.poll_interval_secs {
        Some(0) => 0,
        Some(n) => n.clamp(15, 3600),
        None => {
            let (is_net, _) = detect_network_filesystem(vault_root);
            if is_net {
                60
            } else {
                0
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultTemplateItem {
    pub id: String,
    pub filename: String,
    pub label: String,
    pub description: String,
    pub default_collection: String,
    pub initial_title: String,
    pub content: String,
    pub is_custom: bool,
}

/// List all Markdown templates in `vault/_templates/*.md` (built-in + any user-added templates).
pub fn list_vault_templates(vault_root: &Path) -> Vec<VaultTemplateItem> {
    let dir = vault_root.join("_templates");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in rd.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("md") {
            continue;
        }
        let Some(filename) = path.file_name().and_then(|s| s.to_str()).map(str::to_owned) else {
            continue;
        };
        if is_sync_conflict_filename(&filename) || filename.starts_with('.') {
            continue;
        }
        let id = filename.trim_end_matches(".md").to_owned();
        // Skip internal project-readme & experience templates from regular doc dropdown?
        // Actually keep project-readme out of regular doc dropdown (we have dedicated "新建项目")
        // and experience out (we have dedicated 实战经验 view), unless user wants them — keep clean!
        if id == "project-readme" || id == "experience" {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let (label, description, default_collection, initial_title, is_custom) = match id.as_str() {
            "prd" => (
                "需求文档 (PRD)".to_owned(),
                "需求背景、功能规格、UI 原型引用与验收标准".to_owned(),
                "project".to_owned(),
                "新需求规格".to_owned(),
                false,
            ),
            "design" => (
                "技术设计方案".to_owned(),
                "架构设计、数据模型、接口契约与回滚策略".to_owned(),
                "project".to_owned(),
                "技术设计方案".to_owned(),
                false,
            ),
            "meeting" => (
                "会议纪要".to_owned(),
                "议题、参会人、核心结论与行动项".to_owned(),
                "work".to_owned(),
                "会议纪要".to_owned(),
                false,
            ),
            "study-note" => (
                "技术学习笔记".to_owned(),
                "核心概念、关键代码原理与实战心得".to_owned(),
                "default".to_owned(),
                "技术学习笔记".to_owned(),
                false,
            ),
            "person" => (
                "个人关系档案".to_owned(),
                "姓名、关系、生日、偏好与重要往来记录".to_owned(),
                "people".to_owned(),
                "新联系人档案".to_owned(),
                false,
            ),
            "contract" => (
                "合同台账摘要".to_owned(),
                "合作方、签署/到期时间、金额与履约提醒".to_owned(),
                "work".to_owned(),
                "合同摘要".to_owned(),
                false,
            ),
            _ => {
                let first_h1 = raw
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("# ").map(|s| s.trim().to_owned()))
                    .unwrap_or_else(|| id.clone());
                (
                    first_h1.clone(),
                    format!("自定义模板 (_templates/{filename})"),
                    "default".to_owned(),
                    first_h1,
                    true,
                )
            }
        };

        // Strip YAML frontmatter for the editor body while keeping clean Markdown headings
        let body = strip_frontmatter_for_editor(&raw);
        items.push(VaultTemplateItem {
            id,
            filename,
            label,
            description,
            default_collection,
            initial_title,
            content: body,
            is_custom,
        });
    }
    let rank = |id: &str| match id {
        "prd" => 10,
        "design" => 20,
        "meeting" => 30,
        "study-note" => 40,
        "person" => 50,
        "contract" => 60,
        _ => 100,
    };
    items.sort_by(|a, b| {
        rank(&a.id)
            .cmp(&rank(&b.id))
            .then_with(|| a.label.cmp(&b.label))
    });
    items
}

fn strip_frontmatter_for_editor(raw: &str) -> String {
    let trimmed = raw.trim_start_matches('\u{feff}');
    if let Some(after) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    {
        if let Some(end) = after.find("\n---") {
            return after[end + 4..].trim_start_matches(['\r', '\n']).to_owned();
        }
    }
    raw.to_owned()
}

/// Relative display prefix for UI / API paths (e.g. `"vault"` when sibling to `.data`).
pub fn vault_display_prefix(data_dir: &Path) -> &'static str {
    if data_dir.file_name().and_then(|n| n.to_str()) == Some(".data") {
        "vault"
    } else {
        ".data/vault"
    }
}

pub fn is_private_rel_path(rel: &str) -> bool {
    let norm = rel.replace('\\', "/").to_lowercase();
    norm.split('/').any(|seg| seg == "private")
        || norm.starts_with("life/private/")
        || norm.starts_with("media/photos/")
        || norm.starts_with("media/videos/")
}

pub fn is_archive_rel_path(rel: &str) -> bool {
    let norm = rel.replace('\\', "/").to_lowercase();
    norm == "archive" || norm.starts_with("archive/")
}

pub fn is_sync_conflict_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("sync-conflict") || lower.contains(".conflict.")
}

/// Ensure the complete clean `vault/` directory skeleton, `vault.yaml`, `.gitignore`,
/// `README.md`, and `_templates/*.md` exist without overwriting user customizations.
pub fn ensure_vault_scaffold(vault_root: &Path) -> Result<(), String> {
    let dirs = [
        "_templates",
        "inbox",
        "projects",
        "work/docs",
        "work/contracts",
        "work/meetings",
        "knowledge/tech",
        "knowledge/reading",
        "life/people",
        "life/journal",
        "life/private/contracts",
        "life/private/ids",
        "life/private/finance",
        "life/private/health",
        "_ai/memory/agents",
        "_ai/memory/projects",
        "_ai/experiences/global",
        "_ai/experiences/projects",
        "_ai/experiences/skills",
        "_ai/sessions",
        "_ai/plugins",
        "_ai/blueprints",
        "_ai/packs",
        "media/attachments",
        "media/photos",
        "media/videos",
        "media/files",
        "media/_meta",
        "archive/projects",
    ];
    for rel in dirs {
        let p = vault_root.join(rel);
        std::fs::create_dir_all(&p)
            .map_err(|e| format!("create vault dir '{}': {e}", p.display()))?;
    }

    write_if_missing(&vault_root.join("vault.yaml"), DEFAULT_VAULT_YAML)?;
    write_if_missing(&vault_root.join(".gitignore"), DEFAULT_VAULT_GITIGNORE)?;
    write_if_missing(&vault_root.join("README.md"), DEFAULT_VAULT_README)?;
    write_if_missing(&vault_root.join("life/dates.md"), DEFAULT_LIFE_DATES_MD)?;

    for (name, content) in [
        ("project-readme.md", TEMPLATE_PROJECT_README),
        ("prd.md", TEMPLATE_PRD),
        ("design.md", TEMPLATE_DESIGN),
        ("experience.md", TEMPLATE_EXPERIENCE),
        ("person.md", TEMPLATE_PERSON),
        ("contract.md", TEMPLATE_CONTRACT),
        ("meeting.md", TEMPLATE_MEETING),
        ("study-note.md", TEMPLATE_STUDY_NOTE),
    ] {
        write_if_missing(&vault_root.join("_templates").join(name), content)?;
    }
    Ok(())
}

/// Create the standard self-contained project workspace under `vault/projects/<slug>/`.
pub fn ensure_project_scaffold(vault_root: &Path, project_slug: &str) -> Result<PathBuf, String> {
    let clean = project_slug.trim();
    if clean.is_empty() || clean.contains("..") || clean.contains('/') || clean.contains('\\') {
        return Err(format!("invalid project slug: '{project_slug}'"));
    }
    let root = vault_root.join("projects").join(clean);
    if root.join(".git").exists() {
        return Ok(root);
    }
    for sub in [
        "docs/prd",
        "docs/design",
        "docs/runbooks",
        "docs/meetings",
        "ui/mockups",
        "ui/specs",
        "ui/recordings",
        "files/contracts",
    ] {
        let p = root.join(sub);
        std::fs::create_dir_all(&p)
            .map_err(|e| format!("create project vault dir '{}': {e}", p.display()))?;
    }
    let readme = root.join("README.md");
    if !readme.exists() {
        let content = TEMPLATE_PROJECT_README.replace("{{project}}", clean);
        atomic_write_bytes(&readme, content.as_bytes())
            .map_err(|e| format!("write project README '{}': {e}", readme.display()))?;
    }
    Ok(root)
}

fn write_if_missing(path: &Path, content: &str) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create parent '{}': {e}", parent.display()))?;
    }
    atomic_write_bytes(path, content.as_bytes())
        .map_err(|e| format!("write '{}': {e}", path.display()))
}

const DEFAULT_VAULT_YAML: &str = r#"# Astmora Vault 声明式目录配置（纯文本真源）
# 你可以按需新增自定义目录角色、隐私边界或外部挂载规则，无需修改程序代码。
version: 1

roles:
  inbox: inbox
  projects: projects
  work: work
  knowledge: knowledge
  life: life
  memory: _ai/memory
  media: media
  sessions: _ai/sessions
  archive: archive

privacy:
  # 以下目录默认对工作 Agent 不可见，且禁止上传到云端 AI 模型
  private_paths:
    - life/private
    - media/photos
    - media/videos
  # 归档目录默认退出日常热召回（显式搜索含归档时仍可查）
  archive_paths:
    - archive

ignore:
  - ".git"
  - "node_modules"
  - "*sync-conflict*"
"#;

const DEFAULT_VAULT_GITIGNORE: &str = r#"# Astmora Vault Git 规则：只跟踪纯文本 .md 与配置，自动忽略大体积二进制媒体
*.mp4
*.mov
*.mkv
*.avi
*.webm
*.wav
*.flac
*.zip
*.tar.gz
*.7z
*.rar
*.dmg
*.exe
*.iso
*.psd
*.ai

# 个人相册/视频与强私密目录默认不进 Git（建议走 Syncthing / NAS / 加密备份）
media/photos/**
media/videos/**
life/private/**

# 但始终保留伴随 .md 元数据卡与目录结构说明
!media/_meta/**
!**/*.md
!vault.yaml
!.gitignore

# 忽略多端同步冲突副本与临时文件
*sync-conflict*
*.tmp
*.swp
.DS_Store
Thumbs.db
"#;

const DEFAULT_VAULT_README: &str = r#"# Astmora Vault（个人与工作统一真源库）

> 本目录是 **100% 人类可读的唯一真源**（无数据库、无缓存、无密钥），可直接用任意 Markdown 编辑器 / VS Code 打开，或 `git init` 管理所有纯文本 `.md` 版本历史。SQLite 与 2560 维语义向量索引全部在 `.data/` 中派生，删库后随时可从本目录无损重建。

## 目录地图

- **`inbox/`** — 临时收件箱（随手记、截图、待整理文件）
- **`projects/<项目>/`** — 按项目聚合文档与资料（`README.md`、`docs/{prd,design,runbooks,meetings}/`、`ui/{mockups,specs,recordings}/`、`files/`）
- **`work/`** — 跨项目工作资产（`docs/`、`contracts/`、`meetings/`）
- **`knowledge/`** — 学习与跨项目通用知识（`tech/`、`reading/`）
- **`life/`** — 个人生活与人际关系（`people/`、`dates.md`、`journal/`、`private/{contracts,ids,finance,health}/`）
- **`media/`** — 多媒体与附件库（`attachments/`、`photos/`、`videos/`、`files/`、`_meta/*.md`）
- **`_ai/`** — AI 自动沉淀与扩展资产（`memory/{user.md,agents/*.md,projects/*.md,INDEX.md}`、`experiences/{projects,skills,global}/`、`sessions/`、`plugins/`、`blueprints/`、`packs/`）
- **`archive/`** — 完工项目与历史归档（默认退出日常热召回，随时可查）
- **`_templates/`** — 可自定义的 Markdown 文档/卡片模板
"#;

const DEFAULT_LIFE_DATES_MD: &str = r#"---
title: 生日与重要纪念日总表
collection: life
tags: [生活, 生日, 纪念日]
---

# 生日与重要纪念日

> 也可在 `life/people/<姓名>.md` 的 YAML frontmatter 中填写 `birthday: YYYY-MM-DD`，本页用于一览重要日期。

| 人物 / 事件 | 日期 | 类别 | 备注 |
| :--- | :--- | :--- | :--- |
"#;

const TEMPLATE_PROJECT_README: &str = r#"---
type: project
project: {{project}}
status: active
repos: []
skills: []
tags: []
---

# {{project}}

## 项目目标

-

## 关键链接与代码仓

- 代码仓路径：
- 核心文档：`docs/prd/` · `docs/design/` · `docs/runbooks/`
- UI 设计稿：`ui/mockups/`
- 项目记忆：`_ai/memory/projects/{{project}}.md`
- 避坑经验：`_ai/experiences/projects/{{project}}/`
"#;

const TEMPLATE_PRD: &str = r#"---
title: 需求文档标题
tags: [prd]
status: draft
---

# 需求背景与目标

## 核心场景与用户价值

## 功能规格

## UI / 交互引用

> 示例：`![页面原型](../../ui/mockups/xxx.png)`

## 验收标准
"#;

const TEMPLATE_DESIGN: &str = r#"---
title: 技术设计方案
tags: [design]
---

# 背景与约束

## 架构方案

## 数据模型与接口

## 风险与回滚策略
"#;

const TEMPLATE_EXPERIENCE: &str = r#"---
id: exp_example
title: 实战避坑标题
kind: pitfall
status: verified
load: auto
projects: []
skills: []
tags: []
priority: 60
hits: 0
---

## 触发场景 / 症状

## 根因

## 解决做法 / 避坑要点
"#;

const TEMPLATE_PERSON: &str = r#"---
type: person
name: 姓名
relation: 朋友
birthday: ""
company: ""
phone: ""
tags: [关系]
---

# 姓名

## 基本信息与偏好

- 称呼 / 认识背景：
- 兴趣 / 忌口 / 送礼偏好：

## 重要往来记录

-
"#;

const TEMPLATE_CONTRACT: &str = r#"---
type: contract
title: 合同名称
party: 对方主体
signed_at: ""
expires_at: ""
amount: ""
tags: [合同]
---

# 合同要点摘要

- 原件文件：
- 关键条款与履约节点：
- 续签 / 违约提醒：
"#;

const TEMPLATE_MEETING: &str = r#"---
title: 会议纪要
date: ""
attendees: []
tags: [会议]
---

# 议题

## 核心结论

## 行动项（Action Items）

- [ ]
"#;

const TEMPLATE_STUDY_NOTE: &str = r#"---
title: 技术学习笔记
tags: [学习]
---

# 核心概念

## 关键代码 / 原理

## 实战心得与延伸阅读
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_vault_scaffold_creates_canonical_ai_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        ensure_vault_scaffold(root).unwrap();

        for rel in [
            "_ai/memory/agents",
            "_ai/memory/projects",
            "_ai/experiences/global",
            "_ai/experiences/projects",
            "_ai/experiences/skills",
            "_ai/sessions",
            "_ai/plugins",
            "_ai/blueprints",
            "_ai/packs",
        ] {
            assert!(root.join(rel).is_dir(), "expected {rel} to exist");
        }
        assert!(
            !root.join("capabilities").exists(),
            "capabilities/ must not be created"
        );
        assert!(
            !root.join("memory").exists(),
            "legacy top-level memory/ must not be created"
        );
        assert!(
            !root.join("sessions").exists(),
            "legacy top-level sessions/ must not be created"
        );
    }

    #[test]
    fn ensure_project_scaffold_skips_existing_git_repos() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        // Existing git repo must stay completely untouched
        let git_proj = root.join("projects/myo");
        std::fs::create_dir_all(git_proj.join(".git")).unwrap();
        let res = ensure_project_scaffold(root, "myo").unwrap();
        assert_eq!(res, git_proj);
        assert!(!git_proj.join("README.md").exists());
        assert!(!git_proj.join("docs").exists());
        assert!(!git_proj.join("ui").exists());

        // Brand-new non-git Vault project gets scaffolded cleanly
        let fresh = ensure_project_scaffold(root, "fresh-vault-proj").unwrap();
        assert!(fresh.join("README.md").is_file());
        assert!(fresh.join("docs/prd").is_dir());
        assert!(fresh.join("ui/mockups").is_dir());
    }
}
