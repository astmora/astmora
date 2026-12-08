use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::Duration,
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use astmora_core::{
    capability::{compute_tree_sha256, static_scan_pack},
    domain::validate_id,
};

const MAX_PLUGIN_TEST_TIMEOUT_SECS: u64 = 90;
const MAX_OUTPUT_CHARS: usize = 6_000;

static RELEASE_REPO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn release_repo_mutex() -> &'static Mutex<()> {
    RELEASE_REPO_LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginStagingHandle {
    pub plugin_id: String,
    pub mode: String, // "improve" | "create"
    pub staging_dir: String,
    pub live_dir: String,
    pub live_existed: bool,
    pub live_version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginVerifyResult {
    pub plugin_id: String,
    pub version: String,
    pub manifest_valid: bool,
    pub scan_passed: bool,
    pub scan_summary: String,
    pub scan_findings: Vec<String>,
    pub py_compile_ok: bool,
    pub test_command: String,
    pub test_exit_code: i32,
    pub test_stdout: String,
    pub test_stderr: String,
    pub tree_sha256: String,
    pub diff_summary: String,
    pub all_passed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginReleaseRecord {
    pub plugin_id: String,
    pub version: String,
    pub previous_version: Option<String>,
    pub device_slug: String,
    pub branch: String,
    pub commit_sha: String,
    pub git_tag: String,
    pub tree_sha256: String,
    pub release_repo_dir: String,
    pub live_dir: String,
    pub backup_dir: Option<String>,
    pub pushed_remote: bool,
}

/// Sanitize a device name + daemon ID into a clean, valid Git branch leaf segment.
pub fn build_device_branch_slug(device_name: &str, daemon_id: &str) -> String {
    if let Ok(explicit) = std::env::var("ASTMORA_DEVICE_BRANCH") {
        let cleaned = sanitize_slug(&explicit);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    let name_part = sanitize_slug(device_name);
    let id_clean = sanitize_slug(daemon_id.strip_prefix("dm_").unwrap_or(daemon_id));
    let id_short: String = id_clean.chars().take(8).collect();
    match (name_part.is_empty(), id_short.is_empty()) {
        (false, false) => format!("{name_part}-{id_short}"),
        (false, true) => name_part,
        (true, false) => format!("device-{id_short}"),
        (true, true) => "local-device".to_owned(),
    }
}

pub fn device_branch_name(device_slug: &str) -> String {
    let clean = sanitize_slug(device_slug);
    let leaf = if clean.is_empty() {
        "local-device".to_owned()
    } else {
        clean
    };
    format!("device/{leaf}")
}

/// Prepare an isolated plugin staging directory for Builder (C), NEVER mutating live `_ai/plugins/<id>`.
pub fn prepare_plugin_staging(
    plugins_dir: &Path,
    staging_root: &Path,
    run_id: &str,
    plugin_id: &str,
    mode: &str,
) -> Result<PluginStagingHandle, String> {
    let pid = plugin_id.trim();
    validate_id(pid).map_err(|e| format!("invalid plugin_id '{pid}': {e}"))?;
    let mode_norm = mode.trim().to_ascii_lowercase();
    if !matches!(mode_norm.as_str(), "improve" | "create") {
        return Err("plugin mode must be 'improve' or 'create'".to_owned());
    }

    let live_dir = plugins_dir.join(pid);
    let live_existed = live_dir.is_dir();
    if mode_norm == "improve" && !live_existed {
        return Err(format!(
            "cannot improve plugin '{pid}': directory '{}' does not exist (use mode='create' for new plugins)",
            live_dir.display()
        ));
    }
    if mode_norm == "create" && live_existed {
        return Err(format!(
            "plugin '{pid}' already exists at '{}' (use mode='improve' instead of overwriting with create)",
            live_dir.display()
        ));
    }

    let live_version = if live_existed {
        read_plugin_yaml_version(&live_dir).ok()
    } else {
        None
    };

    let stage_dir = staging_root.join(sanitize_slug(run_id)).join(pid);
    if stage_dir.exists() {
        let _ = std::fs::remove_dir_all(&stage_dir);
    }
    std::fs::create_dir_all(&stage_dir).map_err(|e| format!("create plugin staging dir: {e}"))?;

    if live_existed {
        copy_plugin_tree_clean(&live_dir, &stage_dir)?;
    } else {
        std::fs::create_dir_all(stage_dir.join("scripts"))
            .map_err(|e| format!("create staging scripts dir: {e}"))?;
        std::fs::create_dir_all(stage_dir.join("tests"))
            .map_err(|e| format!("create staging tests dir: {e}"))?;
    }

    Ok(PluginStagingHandle {
        plugin_id: pid.to_owned(),
        mode: mode_norm,
        staging_dir: stage_dir.display().to_string(),
        live_dir: live_dir.display().to_string(),
        live_existed,
        live_version,
    })
}

/// Write or create a file strictly inside `staging_dir`.
pub fn write_plugin_staging_file(
    staging_dir: &Path,
    rel_path: &str,
    content: &str,
) -> Result<String, String> {
    let target = resolve_confined_staging_target(staging_dir, rel_path, true)?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create parent dir: {e}"))?;
    }
    std::fs::write(&target, content)
        .map_err(|e| format!("write staging file '{rel_path}': {e}"))?;
    Ok(format!("wrote {} ({} bytes)", rel_path, content.len()))
}

/// Apply an exact targeted replacement strictly inside `staging_dir`.
pub fn patch_plugin_staging_file(
    staging_dir: &Path,
    rel_path: &str,
    old_text: &str,
    new_text: &str,
) -> Result<String, String> {
    let target = resolve_confined_staging_target(staging_dir, rel_path, false)?;
    if !target.is_file() {
        return Err(format!("staging file '{rel_path}' does not exist"));
    }
    if old_text.is_empty() {
        return Err("old_text must be non-empty".to_owned());
    }
    let content = std::fs::read_to_string(&target)
        .map_err(|e| format!("read staging file '{rel_path}': {e}"))?;
    let count = content.matches(old_text).count();
    if count == 0 {
        return Err(format!("old_text not found in '{rel_path}'"));
    }
    if count > 1 {
        return Err(format!(
            "old_text matched {count} times in '{rel_path}'; include more surrounding context"
        ));
    }
    let updated = content.replacen(old_text, new_text, 1);
    std::fs::write(&target, updated)
        .map_err(|e| format!("write patched staging file '{rel_path}': {e}"))?;
    Ok(format!("patched {rel_path}"))
}

/// Run objective 0-Token plugin verification gates inside `staging_dir`:
/// 1. `PLUGIN.yaml` schema + id + SemVer validation
/// 2. Astmora Zero-Trust `static_scan_pack` security scan
/// 3. `python3 -m py_compile` on every `.py` script/test
/// 4. Real plugin test suite execution (`exit_code == 0`)
pub async fn verify_plugin_staging(
    handle: &PluginStagingHandle,
    explicit_program: Option<&str>,
    explicit_args: &[String],
) -> Result<PluginVerifyResult, String> {
    let stage_dir = PathBuf::from(&handle.staging_dir);
    let live_dir = PathBuf::from(&handle.live_dir);

    // 1. Validate PLUGIN.yaml
    let manifest_path = stage_dir.join("PLUGIN.yaml");
    if !manifest_path.is_file() {
        return Err("staging plugin is missing required `PLUGIN.yaml`".to_owned());
    }
    let raw_yaml =
        std::fs::read_to_string(&manifest_path).map_err(|e| format!("read PLUGIN.yaml: {e}"))?;
    let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(&raw_yaml)
        .map_err(|e| format!("invalid PLUGIN.yaml syntax: {e}"))?;
    let yaml_id = parsed
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if yaml_id != handle.plugin_id {
        return Err(format!(
            "PLUGIN.yaml id '{yaml_id}' must match target plugin_id '{}'",
            handle.plugin_id
        ));
    }
    let version = parsed
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("0.1.0")
        .trim()
        .to_owned();
    let _ = parse_semver(&version)?;

    // 2. Zero-Trust static security scan (native Astmora scanner)
    let scan = static_scan_pack(&stage_dir).map_err(|e| format!("static_scan_pack failed: {e}"))?;
    let scan_passed = !scan.blocked;
    let scan_findings: Vec<String> = scan
        .findings
        .iter()
        .take(12)
        .map(|f| format!("[{:?}] {} ({}): {}", f.severity, f.file, f.rule, f.detail))
        .collect();
    let scan_summary = if scan_passed {
        format!("PASSED (findings={})", scan.findings.len())
    } else {
        format!("BLOCKED (findings={})", scan.findings.len())
    };

    // 3. Python syntax check on all staged `.py` files
    let py_files = collect_py_files(&stage_dir);
    let mut py_compile_ok = true;
    let mut py_compile_err = String::new();
    if !py_files.is_empty() {
        let mut cmd = tokio::process::Command::new("python3");
        cmd.current_dir(&stage_dir)
            .arg("-m")
            .arg("py_compile")
            .args(&py_files)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        match cmd.output().await {
            Ok(out) if out.status.success() => {}
            Ok(out) => {
                py_compile_ok = false;
                py_compile_err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            }
            Err(e) => {
                py_compile_ok = false;
                py_compile_err = format!("py_compile spawn failed: {e}");
            }
        }
    }

    // 4. Execute plugin tests (explicit runner or auto-discovered `tests/test_*.py`)
    let (test_command, test_exit_code, test_stdout, test_stderr) = if !py_compile_ok {
        (
            "python3 -m py_compile".to_owned(),
            1,
            String::new(),
            py_compile_err,
        )
    } else if let Some(prog) = explicit_program.map(str::trim).filter(|s| !s.is_empty()) {
        run_plugin_test_cmd(&stage_dir, prog, explicit_args).await?
    } else if has_python_tests(&stage_dir) {
        run_plugin_test_cmd(
            &stage_dir,
            "python3",
            &[
                "-m".to_owned(),
                "unittest".to_owned(),
                "discover".to_owned(),
                "-s".to_owned(),
                "tests".to_owned(),
            ],
        )
        .await?
    } else {
        (
            "static_scan + py_compile (no tests/ directory)".to_owned(),
            0,
            "no tests/ files present; static scan and py_compile succeeded".to_owned(),
            String::new(),
        )
    };

    // Clean any __pycache__ created during py_compile / unittest before hashing!
    strip_pycache(&stage_dir);

    let tree_sha256 =
        compute_tree_sha256(&stage_dir).map_err(|e| format!("compute_tree_sha256 failed: {e}"))?;
    let diff_summary = compute_dir_diff_summary(&live_dir, &stage_dir);
    let all_passed = scan_passed && py_compile_ok && test_exit_code == 0;

    Ok(PluginVerifyResult {
        plugin_id: handle.plugin_id.clone(),
        version,
        manifest_valid: true,
        scan_passed,
        scan_summary,
        scan_findings,
        py_compile_ok,
        test_command,
        test_exit_code,
        test_stdout,
        test_stderr,
        tree_sha256,
        diff_summary,
        all_passed,
    })
}

/// Auto-publish a verified plugin into:
/// 1. The versioned multi-branch Git release repository (`device/<device_slug>` branch + SemVer auto-bump + `registry.json` v2 + git tag),
/// 2. Live `_ai/plugins/<plugin_id>/` with full pre-release directory backup for 1-click rollback.
///
/// NEVER commits to `main` or other devices' branches; NEVER pushes unless `ASTMORA_TRIAD_PLUGIN_AUTO_PUSH=true`.
pub fn publish_plugin_release(
    workspace_root: &Path,
    data_dir: &Path,
    plugins_dir: &Path,
    handle: &PluginStagingHandle,
    device_slug: &str,
    run_id: &str,
    summary: &str,
) -> Result<PluginReleaseRecord, String> {
    let stage_dir = PathBuf::from(&handle.staging_dir);
    if !stage_dir.is_dir() {
        return Err(format!(
            "plugin staging dir missing: {}",
            stage_dir.display()
        ));
    }

    // Re-verify static security scan right before publish (defense in depth).
    strip_pycache(&stage_dir);
    let scan = static_scan_pack(&stage_dir)
        .map_err(|e| format!("pre-publish static_scan_pack failed: {e}"))?;
    if scan.blocked {
        return Err(format!(
            "pre-publish static security scan blocked release ({} findings)",
            scan.findings.len()
        ));
    }

    // Auto-bump SemVer patch if improving an existing plugin and staging version <= live version.
    let staged_ver = read_plugin_yaml_version(&stage_dir)?;
    let final_version = match handle.live_version.as_deref() {
        Some(live_v) => {
            if compare_semver(&staged_ver, live_v)? <= 0 {
                let bumped = bump_semver_patch(live_v)?;
                rewrite_plugin_yaml_version(&stage_dir.join("PLUGIN.yaml"), &bumped)?;
                bumped
            } else {
                staged_ver
            }
        }
        None => staged_ver,
    };

    let tree_sha256 = compute_tree_sha256(&stage_dir)
        .map_err(|e| format!("compute_tree_sha256 before publish: {e}"))?;
    let branch = device_branch_name(device_slug);
    let git_tag = format!(
        "plugin/{}/v{}/{}",
        handle.plugin_id,
        final_version,
        sanitize_slug(device_slug)
    );

    let release_repo_dir = std::env::var("ASTMORA_TRIAD_PLUGIN_REPO")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace_root.join("_ai").join("plugin-releases"));

    let (commit_sha, pushed_remote) = {
        let _guard = release_repo_mutex()
            .lock()
            .expect("plugin release repo mutex poisoned");
        ensure_release_repo_initialized(&release_repo_dir)?;
        checkout_or_create_device_branch(&release_repo_dir, &branch)?;

        let repo_plugin_dir = release_repo_dir.join("plugins").join(&handle.plugin_id);
        if repo_plugin_dir.exists() {
            std::fs::remove_dir_all(&repo_plugin_dir)
                .map_err(|e| format!("clean old plugin dir in release repo: {e}"))?;
        }
        std::fs::create_dir_all(&repo_plugin_dir)
            .map_err(|e| format!("create plugin dir in release repo: {e}"))?;
        copy_plugin_tree_clean(&stage_dir, &repo_plugin_dir)?;

        update_registry_json(
            &release_repo_dir,
            &handle.plugin_id,
            &final_version,
            &git_tag,
            &tree_sha256,
            device_slug,
            &branch,
            run_id,
            &stage_dir.join("PLUGIN.yaml"),
        )?;

        run_git(&release_repo_dir, &["add", "registry.json", "plugins"])?;
        let commit_msg = format!(
            "release({}): v{} on {} (run {})\n\n{}",
            handle.plugin_id,
            final_version,
            branch,
            run_id,
            summary.chars().take(400).collect::<String>()
        );
        run_git(
            &release_repo_dir,
            &["commit", "--allow-empty", "-m", &commit_msg],
        )?;
        let sha = run_git(&release_repo_dir, &["rev-parse", "HEAD"])?
            .trim()
            .to_owned();
        let _ = run_git(&release_repo_dir, &["tag", "-f", &git_tag, &sha]);

        // Optional push ONLY when explicitly opted in via env var AND remote `origin` exists.
        let mut pushed = false;
        if std::env::var("ASTMORA_TRIAD_PLUGIN_AUTO_PUSH")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false)
        {
            if run_git(&release_repo_dir, &["remote", "get-url", "origin"]).is_ok() {
                if run_git(&release_repo_dir, &["push", "origin", &branch, "--tags"]).is_ok() {
                    pushed = true;
                }
            }
        }
        (sha, pushed)
    };

    // Backup existing live plugin directory (if any) and atomically publish into `_ai/plugins/<id>/`.
    std::fs::create_dir_all(plugins_dir).map_err(|e| format!("create plugins dir: {e}"))?;
    let live_dir = plugins_dir.join(&handle.plugin_id);
    let backup_dir = if live_dir.is_dir() {
        let bk = data_dir
            .join("triad_plugin_backups")
            .join(sanitize_slug(run_id))
            .join(&handle.plugin_id);
        if bk.exists() {
            let _ = std::fs::remove_dir_all(&bk);
        }
        std::fs::create_dir_all(&bk).map_err(|e| format!("create plugin backup dir: {e}"))?;
        copy_plugin_tree_clean(&live_dir, &bk)?;
        Some(bk)
    } else {
        None
    };

    let tmp_live = plugins_dir.join(format!(
        ".{}.triad-tmp-{}",
        handle.plugin_id,
        sanitize_slug(run_id)
    ));
    if tmp_live.exists() {
        let _ = std::fs::remove_dir_all(&tmp_live);
    }
    std::fs::create_dir_all(&tmp_live).map_err(|e| format!("create live tmp dir: {e}"))?;
    copy_plugin_tree_clean(&stage_dir, &tmp_live)?;
    if live_dir.exists() {
        std::fs::remove_dir_all(&live_dir)
            .map_err(|e| format!("remove previous live plugin dir: {e}"))?;
    }
    std::fs::rename(&tmp_live, &live_dir)
        .map_err(|e| format!("atomic publish to '{}': {e}", live_dir.display()))?;

    // Clean staging directory after successful publish.
    let _ = std::fs::remove_dir_all(&stage_dir);

    Ok(PluginReleaseRecord {
        plugin_id: handle.plugin_id.clone(),
        version: final_version,
        previous_version: handle.live_version.clone(),
        device_slug: device_slug.to_owned(),
        branch,
        commit_sha,
        git_tag,
        tree_sha256,
        release_repo_dir: release_repo_dir.display().to_string(),
        live_dir: live_dir.display().to_string(),
        backup_dir: backup_dir.map(|p| p.display().to_string()),
        pushed_remote,
    })
}

/// 1-Click Rollback of a promoted plugin release:
/// 1. Restores `_ai/plugins/<id>` from backup (or removes if newly created).
/// 2. Appends a clean `git revert` commit on the device's own branch in `_ai/plugin-releases`.
pub fn rollback_plugin_release(
    plugin_id: &str,
    live_dir: &Path,
    backup_dir: Option<&Path>,
    release_repo_dir: &Path,
    branch: &str,
    commit_sha: &str,
) -> Result<String, String> {
    if let Some(bk) = backup_dir {
        if bk.is_dir() {
            if live_dir.exists() {
                let _ = std::fs::remove_dir_all(live_dir);
            }
            std::fs::create_dir_all(live_dir)
                .map_err(|e| format!("recreate live plugin dir for rollback: {e}"))?;
            copy_plugin_tree_clean(bk, live_dir)?;
        }
    } else if live_dir.exists() {
        let _ = std::fs::remove_dir_all(live_dir);
    }

    let mut git_note = String::new();
    if release_repo_dir.join(".git").exists() && !branch.is_empty() && !commit_sha.is_empty() {
        let _guard = release_repo_mutex()
            .lock()
            .expect("plugin release repo mutex poisoned");
        if run_git(release_repo_dir, &["checkout", branch]).is_ok() {
            if run_git(release_repo_dir, &["revert", "--no-edit", commit_sha]).is_ok() {
                git_note = format!(
                    " and reverted {} on branch {}",
                    &commit_sha[..commit_sha.len().min(8)],
                    branch
                );
            }
        }
    }

    Ok(format!(
        "rolled back plugin '{plugin_id}' in {}{git_note}",
        live_dir.display()
    ))
}

pub fn cleanup_plugin_staging(staging_dir: &Path) {
    if staging_dir.exists() {
        let _ = std::fs::remove_dir_all(staging_dir);
    }
}

pub fn cleanup_orphan_plugin_staging(staging_root: &Path) -> usize {
    if !staging_root.is_dir() {
        return 0;
    }
    let mut removed = 0usize;
    if let Ok(entries) = std::fs::read_dir(staging_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && std::fs::remove_dir_all(&p).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

fn ensure_release_repo_initialized(repo_dir: &Path) -> Result<(), String> {
    if repo_dir.join(".git").exists() {
        return Ok(());
    }
    std::fs::create_dir_all(repo_dir)
        .map_err(|e| format!("create plugin release repo dir: {e}"))?;
    run_git(repo_dir, &["init", "-b", "main"])?;
    run_git(
        repo_dir,
        &["config", "user.name", "Astmora Triad Release Bot"],
    )?;
    run_git(repo_dir, &["config", "user.email", "triad@astmora.local"])?;
    let init_registry = json!({
        "schema_version": 2,
        "plugins": {},
        "blueprints": {}
    });
    std::fs::write(
        repo_dir.join("registry.json"),
        serde_json::to_string_pretty(&init_registry).unwrap_or_else(|_| "{}".to_owned()),
    )
    .map_err(|e| format!("write initial registry.json: {e}"))?;
    std::fs::create_dir_all(repo_dir.join("plugins")).ok();
    run_git(repo_dir, &["add", "registry.json"])?;
    run_git(
        repo_dir,
        &[
            "commit",
            "-m",
            "chore: initialize multi-branch plugin release registry",
        ],
    )?;
    Ok(())
}

fn checkout_or_create_device_branch(repo_dir: &Path, branch: &str) -> Result<(), String> {
    let exists = Command::new("git")
        .current_dir(repo_dir)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if exists {
        run_git(repo_dir, &["checkout", branch])?;
    } else {
        // Always fork each device's branch cleanly from `main` (never from another device's branch).
        let has_main = Command::new("git")
            .current_dir(repo_dir)
            .args(["show-ref", "--verify", "--quiet", "refs/heads/main"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if has_main {
            run_git(repo_dir, &["checkout", "-b", branch, "main"])?;
        } else {
            run_git(repo_dir, &["checkout", "-b", branch])?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn update_registry_json(
    repo_dir: &Path,
    plugin_id: &str,
    version: &str,
    git_tag: &str,
    tree_sha256: &str,
    device_slug: &str,
    branch: &str,
    run_id: &str,
    manifest_path: &Path,
) -> Result<(), String> {
    let reg_path = repo_dir.join("registry.json");
    let mut reg: Value = if reg_path.is_file() {
        let raw = std::fs::read_to_string(&reg_path).unwrap_or_default();
        serde_json::from_str(&raw).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    };
    if !reg.is_object() {
        reg = json!({});
    }
    let root = reg.as_object_mut().unwrap();
    root.insert("schema_version".to_owned(), json!(2));
    root.entry("blueprints").or_insert_with(|| json!({}));

    let manifest_val: serde_yaml_ng::Value = std::fs::read_to_string(manifest_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or(serde_yaml_ng::Value::Null);
    let name = manifest_val
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(plugin_id)
        .to_owned();
    let category = manifest_val
        .get("category")
        .and_then(|v| v.as_str())
        .unwrap_or("general")
        .to_owned();
    let description = manifest_val
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    let tags: Vec<String> = manifest_val
        .get("tags")
        .and_then(|v| v.as_sequence())
        .map(|seq| {
            seq.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();

    let plugins_obj = root
        .entry("plugins")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| "registry.json plugins field is not an object".to_owned())?;

    let plugin_entry = plugins_obj
        .entry(plugin_id.to_owned())
        .or_insert_with(|| json!({ "versions": {} }));
    if let Some(obj) = plugin_entry.as_object_mut() {
        obj.insert("name".to_owned(), json!(name));
        obj.insert("latest".to_owned(), json!(version));
        obj.insert("category".to_owned(), json!(category));
        obj.insert("tags".to_owned(), json!(tags));
        obj.insert("description".to_owned(), json!(description));
        let versions = obj
            .entry("versions")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| "plugin versions field is not an object".to_owned())?;
        versions.insert(
            version.to_owned(),
            json!({
                "path": format!("plugins/{plugin_id}"),
                "git_tag": git_tag,
                "tree_sha256": tree_sha256,
                "device_slug": device_slug,
                "branch": branch,
                "run_id": run_id,
                "published_at": Utc::now().to_rfc3339(),
                "trained_targets": []
            }),
        );
    }

    let formatted = serde_json::to_string_pretty(&reg).map_err(|e| e.to_string())?;
    std::fs::write(&reg_path, formatted).map_err(|e| format!("write registry.json: {e}"))?;
    Ok(())
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(cwd)
        .args([
            "-c",
            "user.name=Astmora Triad Release Bot",
            "-c",
            "user.email=triad@astmora.local",
        ])
        .args(args)
        .output()
        .map_err(|e| format!("git {:?} spawn failed: {e}", args))?;
    if !out.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn run_plugin_test_cmd(
    stage_dir: &Path,
    program: &str,
    args: &[String],
) -> Result<(String, i32, String, String), String> {
    let prog = program.trim();
    const ALLOWED: &[&str] = &[
        "pytest", "python", "python3", "cargo", "npm", "pnpm", "node", "go",
    ];
    let base = Path::new(prog)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(prog);
    if !ALLOWED.contains(&prog) && !ALLOWED.contains(&base) {
        return Err(format!("plugin test runner '{prog}' is not allowlisted"));
    }
    let mut cmd = tokio::process::Command::new(prog);
    cmd.current_dir(stage_dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn plugin test runner '{prog}': {e}"))?;
    let display = if args.is_empty() {
        prog.to_owned()
    } else {
        format!("{prog} {}", args.join(" "))
    };
    match tokio::time::timeout(
        Duration::from_secs(MAX_PLUGIN_TEST_TIMEOUT_SECS),
        child.wait_with_output(),
    )
    .await
    {
        Ok(Ok(out)) => Ok((
            display,
            out.status.code().unwrap_or(-1),
            truncate_tail(&String::from_utf8_lossy(&out.stdout), MAX_OUTPUT_CHARS),
            truncate_tail(&String::from_utf8_lossy(&out.stderr), MAX_OUTPUT_CHARS),
        )),
        Ok(Err(e)) => Err(format!("plugin test output failed: {e}")),
        Err(_) => Ok((
            display,
            124,
            String::new(),
            format!("plugin test timed out after {MAX_PLUGIN_TEST_TIMEOUT_SECS}s"),
        )),
    }
}

fn read_plugin_yaml_version(dir: &Path) -> Result<String, String> {
    let raw = std::fs::read_to_string(dir.join("PLUGIN.yaml"))
        .map_err(|e| format!("read PLUGIN.yaml: {e}"))?;
    let val: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&raw).map_err(|e| format!("parse PLUGIN.yaml: {e}"))?;
    Ok(val
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("0.1.0")
        .trim()
        .to_owned())
}

fn rewrite_plugin_yaml_version(path: &Path, new_version: &str) -> Result<(), String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("read PLUGIN.yaml: {e}"))?;
    let mut replaced = false;
    let mut out_lines = Vec::new();
    for line in raw.lines() {
        if !replaced && line.trim_start().starts_with("version:") {
            let indent_len = line.len() - line.trim_start().len();
            let indent = &line[..indent_len];
            out_lines.push(format!("{indent}version: \"{new_version}\""));
            replaced = true;
        } else {
            out_lines.push(line.to_owned());
        }
    }
    if !replaced {
        out_lines.insert(0, format!("version: \"{new_version}\""));
    }
    let mut final_txt = out_lines.join("\n");
    final_txt.push('\n');
    std::fs::write(path, final_txt).map_err(|e| format!("rewrite PLUGIN.yaml version: {e}"))
}

fn parse_semver(raw: &str) -> Result<(u64, u64, u64), String> {
    let trimmed = raw.trim().trim_start_matches('v');
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() != 3 {
        return Err(format!(
            "invalid SemVer '{raw}' in PLUGIN.yaml (expected MAJOR.MINOR.PATCH)"
        ));
    }
    let maj = parts[0]
        .parse::<u64>()
        .map_err(|_| format!("invalid SemVer major in '{raw}'"))?;
    let min = parts[1]
        .parse::<u64>()
        .map_err(|_| format!("invalid SemVer minor in '{raw}'"))?;
    let pat_str = parts[2].split(['-', '+']).next().unwrap_or(parts[2]);
    let pat = pat_str
        .parse::<u64>()
        .map_err(|_| format!("invalid SemVer patch in '{raw}'"))?;
    Ok((maj, min, pat))
}

fn compare_semver(a: &str, b: &str) -> Result<i32, String> {
    let pa = parse_semver(a)?;
    let pb = parse_semver(b)?;
    Ok(if pa < pb {
        -1
    } else if pa > pb {
        1
    } else {
        0
    })
}

fn bump_semver_patch(raw: &str) -> Result<String, String> {
    let (maj, min, pat) = parse_semver(raw)?;
    Ok(format!("{maj}.{min}.{}", pat + 1))
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

fn resolve_confined_staging_target(
    staging_dir: &Path,
    rel_path: &str,
    allow_create: bool,
) -> Result<PathBuf, String> {
    let trimmed = rel_path.trim();
    let p = Path::new(trimmed);
    if trimmed.is_empty() || p.is_absolute() {
        return Err("plugin file path must be relative to the plugin staging root".to_owned());
    }
    for comp in p.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("path traversal outside plugin staging root is forbidden".to_owned());
            }
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s == ".git" || s == "__pycache__" {
                    return Err(format!("cannot modify reserved path segment '{s}'"));
                }
            }
            _ => {}
        }
    }
    let root_canon = std::fs::canonicalize(staging_dir)
        .map_err(|e| format!("canonicalize plugin staging dir: {e}"))?;
    let target = root_canon.join(p);
    if target.exists() {
        let canon = std::fs::canonicalize(&target)
            .map_err(|e| format!("canonicalize target '{rel_path}': {e}"))?;
        if !canon.starts_with(&root_canon) {
            return Err("symlink escapes plugin staging root".to_owned());
        }
        Ok(canon)
    } else if allow_create {
        Ok(target)
    } else {
        Err(format!(
            "file '{rel_path}' does not exist in plugin staging"
        ))
    }
}

fn copy_plugin_tree_clean(src: &Path, dst: &Path) -> Result<(), String> {
    let entries =
        std::fs::read_dir(src).map_err(|e| format!("read plugin dir '{}': {e}", src.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            ".git" | "__pycache__" | ".pytest_cache" | ".DS_Store"
        ) || name_str.ends_with(".pyc")
        {
            continue;
        }
        let sp = entry.path();
        let meta =
            std::fs::symlink_metadata(&sp).map_err(|e| format!("stat '{}': {e}", sp.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let dp = dst.join(&name);
        if meta.is_dir() {
            std::fs::create_dir_all(&dp)
                .map_err(|e| format!("create dir '{}': {e}", dp.display()))?;
            copy_plugin_tree_clean(&sp, &dp)?;
        } else if meta.is_file() {
            std::fs::copy(&sp, &dp)
                .map_err(|e| format!("copy '{}' -> '{}': {e}", sp.display(), dp.display()))?;
        }
    }
    Ok(())
}

fn strip_pycache(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let name = entry.file_name();
        let ns = name.to_string_lossy();
        if p.is_dir() {
            if ns == "__pycache__" || ns == ".pytest_cache" {
                let _ = std::fs::remove_dir_all(&p);
            } else {
                strip_pycache(&p);
            }
        } else if ns.ends_with(".pyc") {
            let _ = std::fs::remove_file(&p);
        }
    }
}

fn collect_py_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_py_files_inner(root, root, &mut out);
    out
}

fn collect_py_files_inner(root: &Path, cur: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let ns = entry.file_name().to_string_lossy().into_owned();
        if ns == "__pycache__" || ns == ".git" {
            continue;
        }
        if p.is_dir() {
            collect_py_files_inner(root, &p, out);
        } else if ns.ends_with(".py") {
            if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
}

fn has_python_tests(stage_dir: &Path) -> bool {
    let tests_dir = stage_dir.join("tests");
    if !tests_dir.is_dir() {
        return false;
    }
    std::fs::read_dir(&tests_dir)
        .ok()
        .map(|iter| {
            iter.flatten().any(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with("test_") && n.ends_with(".py")
            })
        })
        .unwrap_or(false)
}

fn compute_dir_diff_summary(live_dir: &Path, stage_dir: &Path) -> String {
    let mut live_map = BTreeMap::new();
    let mut stage_map = BTreeMap::new();
    if live_dir.is_dir() {
        collect_file_bytes(live_dir, live_dir, &mut live_map);
    }
    collect_file_bytes(stage_dir, stage_dir, &mut stage_map);

    let mut lines = Vec::new();
    for (k, v) in &stage_map {
        match live_map.get(k) {
            None => lines.push(format!("+ {k} (new, {} bytes)", v.len())),
            Some(old) if old != v => lines.push(format!(
                "~ {k} (modified, {} -> {} bytes)",
                old.len(),
                v.len()
            )),
            _ => {}
        }
    }
    for k in live_map.keys() {
        if !stage_map.contains_key(k) {
            lines.push(format!("- {k} (removed)"));
        }
    }
    if lines.is_empty() {
        "(no file differences)".to_owned()
    } else {
        lines.join("\n")
    }
}

fn collect_file_bytes(root: &Path, cur: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
    let Ok(entries) = std::fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let ns = entry.file_name().to_string_lossy().into_owned();
        if matches!(ns.as_str(), ".git" | "__pycache__" | ".pytest_cache") || ns.ends_with(".pyc") {
            continue;
        }
        if p.is_dir() {
            collect_file_bytes(root, &p, out);
        } else if p.is_file() {
            if let (Ok(rel), Ok(bytes)) = (p.strip_prefix(root), std::fs::read(&p)) {
                out.insert(rel.to_string_lossy().replace('\\', "/"), bytes);
            }
        }
    }
}

fn truncate_tail(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let skip = total.saturating_sub(max_chars);
    let tail: String = text.chars().skip(skip).collect();
    format!("... ({skip} chars truncated)\n{tail}")
}
