use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::json;

pub const ASTMORA_DEVICE_SKILL_ID: &str = "astmora-device";

pub const ASTMORA_DEVICE_SKILL_MD: &str = r#"---
name: astmora-device
description: "Control local/Mesh desktops (Windows/Linux/macOS) and connected Android phones via the native `astmora` CLI (`astmora desktop`, `astmora phone`, `astmora control`) with zero external dependencies. Use when capturing screens, reading Android ML Kit OCR + accessibility UI trees, clicking/typing/scrolling, opening isolated Android virtual displays, managing desktop virtual displays, or automating cross-device tasks."
---

# Astmora Native Device Control (`astmora-device`)

Use the native `astmora` CLI to control desktops (local host or authorized `astmora-mesh` peers) and connected Android phones directly through Astmora's native `/api/control/*` control plane.

## 0. Fast Path — "多快好省" Super-Control (ALWAYS PREFER FIRST!)

Instead of slow screenshot -> guess coordinates -> click -> wait -> screenshot loops, prefer Astmora's 4 composite Super-Control primitives on BOTH `desktop` and `phone`:

```bash
# 1. Observe with Set-of-Mark (#1..#N badges + compact 1-line legend, auto coordinate grid fallback, optional zoom crop)
astmora desktop <device> observe --save /tmp/obs.jpg --ai --pretty
astmora phone -d <phone> observe --save /tmp/obs.jpg --ai --pretty
astmora desktop <device> observe --crop 200,100,600,400 --save /tmp/zoom.jpg --ai --pretty

# 2. Act by mark ID + automatic post-action settle & diff verification (returns {changed, diff_percent} in ONE turn!)
astmora desktop <device> act --mark 14 --save /tmp/after.jpg --ai --pretty
astmora phone -d <phone> act --mark 5 --ai --pretty

# 3. Batch consecutive steps in ONE round trip (per-step human-takeover guard + live gesture overlay + 1 final screenshot!)
astmora desktop <device> batch --json '{"steps":[{"op":"click","x":733,"y":1056,"wait_ms":600},{"op":"text","text":"notepad","submit":true,"wait_ms":1000},{"op":"text","text":"Hello Astmora!"}]}' --save /tmp/done.jpg --ai --pretty
astmora phone -d <phone> batch --json '{"steps":[{"op":"swipe","x1":720,"y1":2300,"x2":720,"y2":800,"wait_ms":800},{"op":"tap","x":720,"y":1200}]}' --ai --pretty

# 4. Save & replay recurring workflows as parameterized macros (10x faster, zero planning turns)
astmora desktop <device> macro save open_note --json '[{"op":"hotkey","key":"Super_L","wait_ms":500},{"op":"text","text":"{{app}}","submit":true}]' --ai
astmora desktop <device> macro run open_note --json '{"vars":{"app":"notepad"}}' --ai
```

## 0.1 Readiness Check

Verify `astmora` is installed and its local daemon is reachable:

```bash
command -v astmora >/dev/null 2>&1 || { echo "astmora CLI not found in PATH"; exit 1; }
astmora control devices --online --pretty
```

- If the daemon is stopped, start it with `astmora daemon start` (or point to a remote host via `--base http://<host>:8000` / `ASTMORA_BASE`).
- Always pass `--ai` when acting as an AI agent so target hosts enforce human-takeover priority and mobile safety guardrails.

## 1. Desktop Control (`astmora desktop`)

Omit `<device>` to target the local desktop, or pass a Mesh device ID / name:

```bash
# Inspect displays, virtual displays & human-takeover state
astmora desktop status --ai --pretty
astmora desktop <device> status --ai --pretty

# Capture screenshot (ALWAYS prefer --save to keep stdout low-token, then read the image)
astmora desktop screen --save /tmp/astmora_desktop.jpg --ai --pretty
astmora desktop <device> screen --display DP-1 --save /tmp/astmora_desktop.jpg --ai --pretty

# Windows UI Automation semantic tree & actions (prefer over raw coordinates on Windows)
astmora desktop <win_device> ui snapshot --ai --pretty
astmora desktop <win_device> ui click "搜索" --ai

# Mouse, scroll, text & hotkeys
astmora desktop input click 640 400 --ai
astmora desktop input click 640 400 --button right --ai
astmora desktop input scroll -3 --x 640 --y 400 --ai
astmora desktop input text "hello" --submit --ai
astmora desktop input hotkey "ctrl+s" --ai

# Clipboard & desktop virtual displays
astmora desktop clipboard get --ai
astmora desktop clipboard set "copied from agent" --ai
astmora desktop virtual status --ai --pretty
astmora desktop virtual apply --mode extend --width 1920 --height 1080 --ai --pretty
```

## 2. Android Phone Automation (`astmora phone`)

Omit `-d <phone>` to auto-select the sole online Android phone (pass `-d "<name or id>"` when multiple phones are online):

```bash
# Check online phones, battery, accessibilityConnected, shellPrivileged & virtualDisplays
astmora phone devices --pretty
astmora phone status --ai --pretty

# Wake privileged UID 2000 engine (via Shizuku / Root) if shellPrivileged is false
astmora phone boost --ai --pretty

# Prefer an isolated parallel virtual display for single-app tasks (does not disturb main screen)
astmora phone virtual open com.example.app --ai --pretty
# Record the returned displayId (e.g. 2) and pass --display 2 on subsequent calls:

# Observe screen: offline Chinese ML Kit OCR + accessibility clickable targets + saved JPEG
astmora phone screen --display 2 --save /tmp/astmora_phone.jpg --ai --pretty
# Zero-image low-token observation (OCR + targets only)
astmora phone screen --display 2 --omit-image --ai --pretty
# Pure accessibility UI tree snapshot
astmora phone snapshot --display 2 --limit 120 --ai --pretty

# Execute UI actions (prefer semantic shortId / visible text over raw coordinates)
astmora phone action click n12 --display 2 --ai
astmora phone action click "搜索" --display 2 --ai
astmora phone action tap 540 960 --display 2 --ai
astmora phone action type "关键词" --target n8 --clear --submit --display 2 --ai
astmora phone action scroll down --display 2 --ai
astmora phone action key back --display 2 --ai

# Batch known consecutive steps in one RPC
astmora phone steps --display 2 --ai --json '[{"operation":"click","text":"搜索"},{"operation":"type","text":"咖啡","submit":true}]'

# Clean up virtual display when finished (or pull it to the physical screen with `virtual show`)
astmora phone virtual close 2 --ai

# Phone system utilities
astmora phone apps --ai --pretty
astmora phone app open "设置" --ai
astmora phone url "https://example.com" --ai
astmora phone clipboard get --ai
astmora phone clipboard set "text" --ai
astmora phone volume 50 --stream music --ai
astmora phone brightness 70 --ai
astmora phone torch on --ai
astmora phone alarm --hour 8 --minute 0 --message "起床" --ai
astmora phone timer --seconds 300 --ai
astmora phone notify --title "完成" --body "任务已执行" --ai
```

## 3. Raw Native Control RPC (`astmora control invoke`)

For any action not covered by shortcuts:

```bash
astmora control invoke <device> <action> --json '{"key":"value"}' --ai --pretty
```

## 4. Safety & Human-Takeover Guardrails

1. **Always pass `--ai`** on automated commands.
2. **Respect human takeover (desktop & phone)**: when `astmora` commands run with `--ai`, the Astmora desktop app automatically pops open a floating observation & takeover window. If the user clicks "接管" or directly interacts with the screen (`human_takeover_active`), pause immediately until the user clicks "交还 AI" (or inspect with `astmora phone takeover status` / `astmora desktop takeover status`).
3. **Never auto-confirm sensitive actions**: strictly refuse to click payment confirmations, transfers, orders, passwords, biometric prompts, CAPTCHAs, sensitive outbound messages, or destructive deletions/uninstalls. Stop at the confirmation screen and ask the user to take over (for Android virtual displays, you may bring the app to the main screen via `astmora phone virtual show <displayId>` or direct the user to Astmora's remote control view).
"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillAction {
    Install {
        targets: Vec<String>,
        custom_dir: Option<PathBuf>,
        skill: Option<String>,
    },
    Uninstall {
        targets: Vec<String>,
        custom_dir: Option<PathBuf>,
        skill: Option<String>,
    },
    List {
        json: bool,
    },
    Print {
        skill: Option<String>,
    },
}

#[derive(Clone, Debug)]
struct SkillTargetRoot {
    id: &'static str,
    label: &'static str,
    detect_dir: PathBuf,
    skills_dir: PathBuf,
    always_default: bool,
}

fn user_home_dir() -> Result<PathBuf, String> {
    if let Some(explicit) = std::env::var_os("ASTMORA_USER_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(explicit));
    }
    if cfg!(windows) {
        if let Some(up) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(up));
        }
        if let (Some(drive), Some(path)) = (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH")) {
            if !drive.is_empty() && !path.is_empty() {
                let mut combined = drive;
                combined.push(path);
                return Ok(PathBuf::from(combined));
            }
        }
        if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(h));
        }
    } else {
        if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(h));
        }
        if let Some(up) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(up));
        }
    }
    Err("无法定位用户主目录（HOME / USERPROFILE 未设置）".to_owned())
}

fn skill_targets_for_home(home: &Path) -> Vec<SkillTargetRoot> {
    vec![
        SkillTargetRoot {
            id: "agents",
            label: "Universal Agent Skills (~/.agents/skills)",
            detect_dir: home.join(".agents"),
            skills_dir: home.join(".agents").join("skills"),
            always_default: true,
        },
        SkillTargetRoot {
            id: "claude",
            label: "Claude Code (~/.claude/skills)",
            detect_dir: home.join(".claude"),
            skills_dir: home.join(".claude").join("skills"),
            always_default: false,
        },
        SkillTargetRoot {
            id: "codex",
            label: "Codex CLI (~/.codex/skills)",
            detect_dir: home.join(".codex"),
            skills_dir: home.join(".codex").join("skills"),
            always_default: false,
        },
        SkillTargetRoot {
            id: "grok",
            label: "Grok CLI (~/.grok/skills)",
            detect_dir: home.join(".grok"),
            skills_dir: home.join(".grok").join("skills"),
            always_default: false,
        },
        SkillTargetRoot {
            id: "agy",
            label: "Antigravity / AGY (~/.gemini/config/skills)",
            detect_dir: home.join(".gemini").join("config"),
            skills_dir: home.join(".gemini").join("config").join("skills"),
            always_default: false,
        },
        SkillTargetRoot {
            id: "gemini",
            label: "Gemini CLI (~/.gemini/skills)",
            detect_dir: home.join(".gemini").join("skills"),
            skills_dir: home.join(".gemini").join("skills"),
            always_default: false,
        },
        SkillTargetRoot {
            id: "cursor",
            label: "Cursor (~/.cursor/skills)",
            detect_dir: home.join(".cursor"),
            skills_dir: home.join(".cursor").join("skills"),
            always_default: false,
        },
        SkillTargetRoot {
            id: "opencode",
            label: "OpenCode (~/.config/opencode/skills)",
            detect_dir: home.join(".config").join("opencode"),
            skills_dir: home.join(".config").join("opencode").join("skills"),
            always_default: false,
        },
        SkillTargetRoot {
            id: "pi",
            label: "Pi Coding Agent (~/.pi/agent/skills)",
            detect_dir: home.join(".pi").join("agent"),
            skills_dir: home.join(".pi").join("agent").join("skills"),
            always_default: false,
        },
    ]
}

fn resolve_skill_content(skill: Option<&str>) -> Result<(&'static str, &'static str), String> {
    let id = skill.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(ASTMORA_DEVICE_SKILL_ID);
    match id {
        ASTMORA_DEVICE_SKILL_ID | "device" | "all" => Ok((ASTMORA_DEVICE_SKILL_ID, ASTMORA_DEVICE_SKILL_MD)),
        other => Err(format!(
            "未知 Skill `{other}`（目前内置可安装 Skill：{ASTMORA_DEVICE_SKILL_ID}）"
        )),
    }
}

fn select_target_dirs(
    home: &Path,
    targets: &[String],
    custom_dir: Option<&Path>,
    for_uninstall: bool,
) -> Result<Vec<(String, PathBuf)>, String> {
    if let Some(dir) = custom_dir {
        return Ok(vec![(format!("custom ({})", dir.display()), dir.to_path_buf())]);
    }
    let known = skill_targets_for_home(home);
    if targets.is_empty() {
        let selected: Vec<(String, PathBuf)> = known
            .into_iter()
            .filter(|t| {
                if for_uninstall {
                    t.skills_dir.exists()
                } else {
                    t.always_default || t.detect_dir.exists()
                }
            })
            .map(|t| (format!("{} — {}", t.id, t.label), t.skills_dir))
            .collect();
        return Ok(selected);
    }

    let mut out = Vec::new();
    for raw in targets {
        for part in raw.split(',') {
            let key = part.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            if key == "all" {
                for t in &known {
                    if !out.iter().any(|(_, p)| p == &t.skills_dir) {
                        out.push((format!("{} — {}", t.id, t.label), t.skills_dir.clone()));
                    }
                }
                continue;
            }
            let canonical_key = match key.as_str() {
                "gork" | "grok-cli" | "grok_cli" => "grok",
                "claudecode" | "claude-code" | "claude_code" => "claude",
                "antigravity" | "agy-cli" | "agy_cli" => "agy",
                "codex-cli" | "codex_cli" => "codex",
                "gemini-cli" | "gemini_cli" => "gemini",
                other => other,
            };
            let matched = known
                .iter()
                .find(|t| t.id == canonical_key)
                .ok_or_else(|| {
                    format!(
                        "未知目标 Agent `{key}`（可选：all / agents / claude / codex / grok / agy / gemini / cursor / opencode / pi，或使用 --dir <路径>）"
                    )
                })?;
            if !out.iter().any(|(_, p)| p == &matched.skills_dir) {
                out.push((
                    format!("{} — {}", matched.id, matched.label),
                    matched.skills_dir.clone(),
                ));
            }
        }
    }
    Ok(out)
}

pub fn run_skill(action: SkillAction) -> Result<(), String> {
    let home = user_home_dir()?;
    run_skill_at_home(&home, action)
}

pub fn run_skill_at_home(home: &Path, action: SkillAction) -> Result<(), String> {
    match action {
        SkillAction::Print { skill } => {
            let (_id, body) = resolve_skill_content(skill.as_deref())?;
            print!("{body}");
            Ok(())
        }
        SkillAction::List { json: as_json } => {
            let known = skill_targets_for_home(home);
            let mut rows = Vec::new();
            for t in &known {
                let skill_file = t.skills_dir.join(ASTMORA_DEVICE_SKILL_ID).join("SKILL.md");
                let installed = skill_file.is_file();
                let detected = t.always_default || t.detect_dir.exists();
                rows.push(json!({
                    "target": t.id,
                    "label": t.label,
                    "detected": detected,
                    "installed": installed,
                    "path": skill_file.to_string_lossy(),
                }));
            }
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "skill": ASTMORA_DEVICE_SKILL_ID,
                        "targets": rows,
                    }))
                    .unwrap_or_default()
                );
            } else {
                println!("内置外部 Agent Skill：{ASTMORA_DEVICE_SKILL_ID}");
                for r in &rows {
                    let mark = if r["installed"].as_bool().unwrap_or(false) {
                        "✓ 已安装"
                    } else if r["detected"].as_bool().unwrap_or(false) {
                        "○ 未安装（已检测到目录）"
                    } else {
                        "· 未检测到"
                    };
                    println!(
                        "  {:<10} {}  ({})",
                        r["target"].as_str().unwrap_or(""),
                        mark,
                        r["path"].as_str().unwrap_or("")
                    );
                }
            }
            Ok(())
        }
        SkillAction::Install {
            targets,
            custom_dir,
            skill,
        } => {
            let (skill_id, body) = resolve_skill_content(skill.as_deref())?;
            let roots = select_target_dirs(home, &targets, custom_dir.as_deref(), false)?;
            if roots.is_empty() {
                return Err("没有匹配的安装目录，请指定 `--target all` 或 `--dir <路径>`".into());
            }
            println!("正在安装 Skill `{skill_id}`：");
            for (label, skills_root) in roots {
                let skill_dir = skills_root.join(skill_id);
                fs::create_dir_all(&skill_dir)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", skill_dir.display()))?;
                let file_path = skill_dir.join("SKILL.md");
                fs::write(&file_path, body)
                    .map_err(|e| format!("写入 {} 失败：{e}", file_path.display()))?;
                println!("  ✓ {label} -> {}", file_path.display());
            }
            println!(
                "\n提示：其他 Agent（Claude Code / Codex / Cursor / OpenCode / Pi 等）现在可以直接调用 `astmora desktop` / `astmora phone` / `astmora control` 控制你的电脑和 Android 手机。"
            );
            Ok(())
        }
        SkillAction::Uninstall {
            targets,
            custom_dir,
            skill,
        } => {
            let (skill_id, _) = resolve_skill_content(skill.as_deref())?;
            let roots = select_target_dirs(home, &targets, custom_dir.as_deref(), true)?;
            let mut removed = 0usize;
            for (label, skills_root) in roots {
                let skill_dir = skills_root.join(skill_id);
                if skill_dir.exists() {
                    fs::remove_dir_all(&skill_dir)
                        .map_err(|e| format!("删除 {} 失败：{e}", skill_dir.display()))?;
                    println!("  ✓ 已卸载 {label} ({})", skill_dir.display());
                    removed += 1;
                }
            }
            if removed == 0 {
                println!("未找到已安装的 `{skill_id}`。");
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_auto_detected_and_custom_dirs_and_uninstalls_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::create_dir_all(home.join(".codex")).unwrap();

        // Default install hits `~/.agents/skills` + detected `.claude` and `.codex`, skips undetected `.cursor`.
        run_skill_at_home(
            home,
            SkillAction::Install {
                targets: Vec::new(),
                custom_dir: None,
                skill: None,
            },
        )
        .unwrap();

        let agents_md = home.join(".agents/skills/astmora-device/SKILL.md");
        let claude_md = home.join(".claude/skills/astmora-device/SKILL.md");
        let codex_md = home.join(".codex/skills/astmora-device/SKILL.md");
        let cursor_md = home.join(".cursor/skills/astmora-device/SKILL.md");

        assert!(agents_md.is_file());
        assert!(claude_md.is_file());
        assert!(codex_md.is_file());
        assert!(!cursor_md.exists());
        let content = fs::read_to_string(&claude_md).unwrap();
        assert!(content.contains("name: astmora-device"));
        assert!(content.contains("astmora phone"));
        assert!(content.contains("astmora desktop"));
        assert!(!content.to_ascii_lowercase().contains("moralink"));

        // Explicit custom dir install
        let custom = home.join("project/.claude/skills");
        run_skill_at_home(
            home,
            SkillAction::Install {
                targets: Vec::new(),
                custom_dir: Some(custom.clone()),
                skill: None,
            },
        )
        .unwrap();
        assert!(custom.join("astmora-device/SKILL.md").is_file());

        // Uninstall all detected
        run_skill_at_home(
            home,
            SkillAction::Uninstall {
                targets: Vec::new(),
                custom_dir: None,
                skill: None,
            },
        )
        .unwrap();
        assert!(!agents_md.exists());
        assert!(!claude_md.exists());
        assert!(!codex_md.exists());
    }
}
