use std::{
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
    time::Duration,
};

use chrono::Utc;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::config::ConfigStore;

/// Hard ceiling for a downloaded release artifact (defends against OOM / disk exhaustion).
const MAX_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum number of HTTP redirects followed while downloading an artifact.
const MAX_REDIRECT_HOPS: usize = 3;

fn detect_platform() -> String {
    if cfg!(target_os = "linux") {
        if cfg!(target_arch = "aarch64") {
            "linux-arm64".to_owned()
        } else {
            "linux-x64".to_owned()
        }
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "macos-arm64".to_owned()
        } else {
            "macos-x64".to_owned()
        }
    } else if cfg!(target_os = "windows") {
        "windows-x64".to_owned()
    } else {
        "linux-x64".to_owned()
    }
}

fn config_bool(config: &ConfigStore, key: &str) -> Option<bool> {
    if let Some(val) = config.get_enabled_value(key) {
        return Some(matches!(
            val.to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ));
    }
    std::env::var(key).ok().map(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn config_u64(config: &ConfigStore, key: &str) -> Option<u64> {
    config
        .get_enabled_value(key)
        .or_else(|| std::env::var(key).ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SelfUpdateConfig {
    pub releases_url: String,
    pub app_slug: String,
    pub channel: String,
    pub platform: String,
    pub current_version_code: i64,
    pub current_version_name: String,
    #[serde(default, skip_serializing)]
    pub download_token: Option<String>,
    pub slots_dir: PathBuf,
    pub bin_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_cmd: Option<String>,
}

fn non_empty_config_or_env(config: &ConfigStore, key: &str) -> Option<String> {
    if let Some(val) = config.get_enabled_value(key) {
        return Some(val);
    }
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn user_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."))
}

impl SelfUpdateConfig {
    pub fn resolve(config: &ConfigStore) -> Self {
        let releases_url = non_empty_config_or_env(config, "ASTMORA_RELEASES_URL")
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_owned();
        let app_slug = non_empty_config_or_env(config, "ASTMORA_RELEASES_APP_SLUG")
            .unwrap_or_else(|| "astmora".to_owned());
        let channel = non_empty_config_or_env(config, "ASTMORA_RELEASES_CHANNEL")
            .unwrap_or_else(|| "stable".to_owned());
        let platform = non_empty_config_or_env(config, "ASTMORA_RELEASES_PLATFORM")
            .unwrap_or_else(detect_platform);
        let current_version_code = non_empty_config_or_env(config, "ASTMORA_APP_VERSION_CODE")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let download_token = non_empty_config_or_env(config, "ASTMORA_RELEASES_DOWNLOAD_TOKEN");
        let slots_dir = non_empty_config_or_env(config, "ASTMORA_APP_SLOTS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                user_home_dir()
                    .join(".local")
                    .join("lib")
                    .join("astmora")
                    .join("app")
            });
        let bin_name = non_empty_config_or_env(config, "ASTMORA_APP_BIN_NAME")
            .unwrap_or_else(|| "astmora".to_owned());
        let restart_cmd = non_empty_config_or_env(config, "ASTMORA_APP_RESTART_CMD");

        Self {
            releases_url,
            app_slug,
            channel,
            platform,
            current_version_code,
            current_version_name: env!("CARGO_PKG_VERSION").to_owned(),
            download_token,
            slots_dir,
            bin_name,
            restart_cmd,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateCheckReport {
    pub ok: bool,
    pub releases_url: String,
    pub app_slug: String,
    pub platform: String,
    pub channel: String,
    pub current_version_code: i64,
    pub current_version_name: String,
    pub has_update: bool,
    pub force_update: bool,
    pub version_code: i64,
    pub version_name: String,
    pub min_required_code: i64,
    pub notes: String,
    pub filename: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub download_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateApplyReport {
    pub ok: bool,
    pub updated: bool,
    pub version_code: i64,
    pub version_name: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_db_path: Option<String>,
    pub restarted: bool,
    pub rolled_back: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalRollbackReport {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_slot: Option<String>,
    pub restarted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn hex_digest(hasher: Sha256) -> String {
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Strict origin comparison (scheme + case-insensitive host + effective port).
fn same_origin(base_url: &str, target_url: &str) -> bool {
    let base = match reqwest::Url::parse(base_url.trim()) {
        Ok(u) => u,
        Err(_) => return false,
    };
    let target = match reqwest::Url::parse(target_url.trim()) {
        Ok(u) => u,
        Err(_) => return false,
    };
    if base.scheme() != target.scheme() {
        return false;
    }
    match (base.host_str(), target.host_str()) {
        (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => {}
        _ => return false,
    }
    base.port_or_known_default() == target.port_or_known_default()
}

/// Reject anything that is not a single plain file name (no separators, no traversal).
fn validate_bin_name(raw: &str) -> Result<&str, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("release binary name must not be empty".to_owned());
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err(format!(
            "release binary name must not contain path separators: {trimmed}"
        ));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(format!(
            "release binary name must be a plain file name: {trimmed}"
        ));
    }
    let mut components = Path::new(trimmed).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed),
        _ => Err(format!(
            "release binary name must be a single path component: {trimmed}"
        )),
    }
}

/// Removes the in-progress artifact file unless the atomic rename succeeded.
struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(ref path) = self.path {
            let _ = fs::remove_file(path);
        }
    }
}

fn sanitize_version_slug(raw: &str) -> String {
    let mapped: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stripped = mapped.trim_start_matches('.');
    let mut clean = String::with_capacity(stripped.len());
    let mut dots = 0usize;
    for c in stripped.chars() {
        if c == '.' {
            dots += 1;
            continue;
        }
        if dots == 1 {
            clean.push('.');
        } else if dots > 1 {
            clean.push('_');
        }
        dots = 0;
        clean.push(c);
    }
    if dots == 1 {
        clean.push('.');
    } else if dots > 1 {
        clean.push('_');
    }
    if clean.is_empty() {
        "unknown".to_owned()
    } else {
        clean
    }
}

fn atomic_swap_symlink(link_path: &Path, target: &Path) -> Result<(), String> {
    let parent = link_path
        .parent()
        .ok_or_else(|| "symlink path has no parent directory".to_owned())?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("create slots dir {}: {e}", parent.display()))?;
    let tmp_name = format!(
        ".{}.swap-{}",
        link_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("slot"),
        &Uuid::new_v4().simple().to_string()[..8]
    );
    let tmp_path = parent.join(tmp_name);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, &tmp_path).map_err(|e| {
            format!(
                "create temp symlink {} -> {}: {e}",
                tmp_path.display(),
                target.display()
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        return Err("atomic symlink swap requires unix platform".to_owned());
    }
    if let Err(e) = fs::rename(&tmp_path, link_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "rename temp symlink {} -> {}: {e}",
            tmp_path.display(),
            link_path.display()
        ));
    }
    Ok(())
}

fn backup_sqlite_db(
    src_db: &Path,
    backups_dir: &Path,
    version_code: i64,
) -> Result<Option<PathBuf>, String> {
    if !src_db.is_file() {
        return Ok(None);
    }
    fs::create_dir_all(backups_dir)
        .map_err(|e| format!("create backups dir {}: {e}", backups_dir.display()))?;
    let ts = Utc::now().format("%Y%m%dT%H%M%S");
    let backup_path = backups_dir.join(format!("astmora-v{version_code}-{ts}.db"));
    if backup_path.exists() {
        let _ = fs::remove_file(&backup_path);
    }

    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let vacuum_res: Result<(), String> = (|| {
        let conn = Connection::open_with_flags(src_db, flags).map_err(|e| e.to_string())?;
        let _ = conn.busy_timeout(Duration::from_millis(3000));
        let escaped = backup_path.to_string_lossy().replace('\'', "''");
        conn.execute_batch(&format!("VACUUM INTO '{escaped}';"))
            .map_err(|e| e.to_string())
    })();

    if let Err(vac_err) = vacuum_res {
        let _ = fs::remove_file(&backup_path);
        fs::copy(src_db, &backup_path).map_err(|cp_err| {
            format!("sqlite hot backup failed (VACUUM INTO: {vac_err}; copy fallback: {cp_err})")
        })?;
    }

    if let Ok(read_dir) = fs::read_dir(backups_dir) {
        let mut entries: Vec<(std::time::SystemTime, PathBuf)> = read_dir
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("db"))
            .map(|p| {
                let mtime = p
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                (mtime, p)
            })
            .collect();
        entries.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, old) in entries.into_iter().skip(5) {
            let _ = fs::remove_file(old);
        }
    }

    Ok(Some(backup_path))
}

fn set_executable_mode(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path)
            .map_err(|e| format!("stat {}: {e}", path.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).map_err(|e| format!("chmod {}: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn run_restart_cmd(cmd: &str) -> Result<(), String> {
    let out = Command::new("sh")
        .args(["-c", cmd])
        .output()
        .map_err(|e| format!("spawn restart_cmd `{cmd}`: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        Err(format!(
            "restart_cmd exited non-zero ({}): {} {}",
            out.status,
            stdout.trim(),
            stderr.trim()
        ))
    }
}

pub async fn check_for_update(cfg: &SelfUpdateConfig) -> Result<UpdateCheckReport, String> {
    let base = cfg.releases_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("未配置发布中心地址（请设置环境变量或配置项 ASTMORA_RELEASES_URL）".to_owned());
    }
    let url = format!("{base}/api/v1/apps/{}/latest", cfg.app_slug);
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("build update check http client: {e}"))?;

    let mut req = client.get(&url).query(&[
        ("platform", cfg.platform.as_str()),
        ("channel", cfg.channel.as_str()),
        ("current_code", &cfg.current_version_code.to_string()),
    ]);
    if let Some(ref tok) = cfg.download_token {
        if !tok.trim().is_empty() {
            req = req.bearer_auth(tok.trim());
        }
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("query release manifest {url}: {e}"))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(UpdateCheckReport {
            ok: true,
            releases_url: base.to_owned(),
            app_slug: cfg.app_slug.clone(),
            platform: cfg.platform.clone(),
            channel: cfg.channel.clone(),
            current_version_code: cfg.current_version_code,
            current_version_name: cfg.current_version_name.clone(),
            has_update: false,
            force_update: false,
            version_code: 0,
            version_name: String::new(),
            min_required_code: 0,
            notes: String::new(),
            filename: String::new(),
            size_bytes: 0,
            sha256: String::new(),
            download_url: String::new(),
        });
    }
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("release manifest check failed ({status}): {text}"));
    }

    let val: Value =
        serde_json::from_str(&text).map_err(|e| format!("parse release manifest: {e}"))?;
    let version_code = val.get("version_code").and_then(Value::as_i64).unwrap_or(0);
    let has_update = val
        .get("has_update")
        .and_then(Value::as_bool)
        .unwrap_or(version_code > cfg.current_version_code);
    let force_update = val
        .get("force_update")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let version_name = val
        .get("version_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let min_required_code = val
        .get("min_required_code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let notes = val
        .get("notes")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let filename = val
        .get("filename")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let size_bytes = val.get("size_bytes").and_then(Value::as_i64).unwrap_or(0);
    let sha256 = val
        .get("sha256")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let raw_dl = val
        .get("download_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let download_url = if raw_dl.is_empty() {
        String::new()
    } else if raw_dl.starts_with("http://") || raw_dl.starts_with("https://") {
        raw_dl.to_owned()
    } else {
        format!("{base}/{}", raw_dl.trim_start_matches('/'))
    };

    Ok(UpdateCheckReport {
        ok: true,
        releases_url: base.to_owned(),
        app_slug: cfg.app_slug.clone(),
        platform: cfg.platform.clone(),
        channel: cfg.channel.clone(),
        current_version_code: cfg.current_version_code,
        current_version_name: cfg.current_version_name.clone(),
        has_update,
        force_update,
        version_code,
        version_name,
        min_required_code,
        notes,
        filename,
        size_bytes,
        sha256,
        download_url,
    })
}

pub async fn apply_update(
    cfg: &SelfUpdateConfig,
    app_db_path: &Path,
    restart: bool,
    force: bool,
) -> Result<UpdateApplyReport, String> {
    apply_update_with_limit(cfg, app_db_path, restart, force, MAX_ARTIFACT_BYTES).await
}

async fn apply_update_with_limit(
    cfg: &SelfUpdateConfig,
    app_db_path: &Path,
    restart: bool,
    force: bool,
    max_artifact_bytes: u64,
) -> Result<UpdateApplyReport, String> {
    let bin_name = validate_bin_name(&cfg.bin_name)?.to_owned();
    let manifest = check_for_update(cfg).await?;
    if !manifest.has_update && !force {
        return Ok(UpdateApplyReport {
            ok: true,
            updated: false,
            version_code: manifest.version_code,
            version_name: manifest.version_name,
            sha256: manifest.sha256,
            release_dir: None,
            current_slot: fs::read_link(cfg.slots_dir.join("current"))
                .ok()
                .map(|p| p.display().to_string()),
            previous_slot: fs::read_link(cfg.slots_dir.join("previous"))
                .ok()
                .map(|p| p.display().to_string()),
            backup_db_path: None,
            restarted: false,
            rolled_back: false,
            error: None,
        });
    }
    if manifest.download_url.is_empty() {
        return Err("no release artifact available in Release Center".to_owned());
    }
    if manifest.sha256.is_empty() {
        return Err("release manifest missing required sha256 digest".to_owned());
    }

    let release_dir_name = format!(
        "v{}-{}",
        manifest.version_code,
        sanitize_version_slug(&manifest.version_name)
    );
    let release_dir = cfg.slots_dir.join("releases").join(&release_dir_name);
    fs::create_dir_all(&release_dir)
        .map_err(|e| format!("create release slot {}: {e}", release_dir.display()))?;

    let token = cfg
        .download_token
        .as_deref()
        .map(str::trim)
        .filter(|tok| !tok.is_empty());
    let attach_token = token.is_some() && same_origin(&cfg.releases_url, &manifest.download_url);
    let redirect_base = cfg.releases_url.trim().trim_end_matches('/').to_owned();
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(180))
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECT_HOPS {
                return attempt.stop();
            }
            if attach_token && !same_origin(&redirect_base, attempt.url().as_str()) {
                return attempt
                    .error("cross-origin redirect refused for authenticated artifact download");
            }
            attempt.follow()
        }))
        .build()
        .map_err(|e| format!("build download client: {e}"))?;
    let mut dl_req = client.get(&manifest.download_url);
    if attach_token {
        if let Some(tok) = token {
            dl_req = dl_req.bearer_auth(tok);
        }
    }
    let mut dl_resp = dl_req
        .send()
        .await
        .map_err(|e| format!("download artifact {}: {e}", manifest.download_url))?;
    if !dl_resp.status().is_success() {
        let st = dl_resp.status();
        let body = dl_resp.text().await.unwrap_or_default();
        return Err(format!("artifact download failed ({st}): {body}"));
    }

    let release_bin = release_dir.join(&bin_name);
    let tmp_bin = release_dir.join(format!(
        ".{}.tmp-{}",
        bin_name,
        &Uuid::new_v4().simple().to_string()[..8]
    ));
    let mut tmp_guard = TempFileGuard::new(tmp_bin.clone());
    let mut tmp_file = tokio::fs::File::create(&tmp_bin)
        .await
        .map_err(|e| format!("create temp artifact {}: {e}", tmp_bin.display()))?;
    let mut hasher = Sha256::new();
    let mut total_bytes: u64 = 0;
    while let Some(chunk) = dl_resp
        .chunk()
        .await
        .map_err(|e| format!("read artifact chunk: {e}"))?
    {
        total_bytes = total_bytes.saturating_add(chunk.len() as u64);
        if total_bytes > max_artifact_bytes {
            return Err("release artifact exceeded maximum size limit".to_owned());
        }
        hasher.update(&chunk);
        tmp_file
            .write_all(&chunk)
            .await
            .map_err(|e| format!("write temp artifact {}: {e}", tmp_bin.display()))?;
    }
    tmp_file
        .flush()
        .await
        .map_err(|e| format!("flush temp artifact {}: {e}", tmp_bin.display()))?;
    tmp_file
        .sync_all()
        .await
        .map_err(|e| format!("sync temp artifact {}: {e}", tmp_bin.display()))?;
    drop(tmp_file);

    let computed_sha = hex_digest(hasher);
    if computed_sha != manifest.sha256 {
        return Err(format!(
            "SHA-256 verification failed: expected {}, computed {}",
            manifest.sha256, computed_sha
        ));
    }

    let src_db = app_db_path.to_path_buf();
    let backups_dir = cfg.slots_dir.join("backups");
    let vcode = manifest.version_code;
    let backup_opt =
        tokio::task::spawn_blocking(move || backup_sqlite_db(&src_db, &backups_dir, vcode))
            .await
            .map_err(|e| format!("backup task join error: {e}"))??;
    let backup_db_path = backup_opt.map(|p| p.display().to_string());

    set_executable_mode(&tmp_bin)?;
    fs::rename(&tmp_bin, &release_bin).map_err(|e| {
        format!(
            "atomic rename {} -> {}: {e}",
            tmp_bin.display(),
            release_bin.display()
        )
    })?;
    tmp_guard.disarm();

    let _ = fs::write(
        release_dir.join("release_meta.json"),
        serde_json::to_string_pretty(&json!({
            "app_slug": manifest.app_slug,
            "platform": manifest.platform,
            "channel": manifest.channel,
            "version_code": manifest.version_code,
            "version_name": manifest.version_name,
            "sha256": computed_sha,
            "download_url": manifest.download_url,
            "installed_at": Utc::now().to_rfc3339(),
        }))
        .unwrap_or_default(),
    );

    let current_link = cfg.slots_dir.join("current");
    let previous_link = cfg.slots_dir.join("previous");
    let old_current = fs::read_link(&current_link).ok();
    let old_previous = fs::read_link(&previous_link).ok();
    if let Some(ref prev) = old_current {
        if prev != &release_dir {
            atomic_swap_symlink(&previous_link, prev)?;
        }
    }
    atomic_swap_symlink(&current_link, &release_dir)?;

    if restart {
        if let Some(ref cmd) = cfg.restart_cmd {
            let cmd = cmd.clone();
            let res = tokio::task::spawn_blocking(move || run_restart_cmd(&cmd))
                .await
                .map_err(|e| format!("restart join error: {e}"))?;
            if let Err(err) = res {
                let mut rolled_back = false;
                if let Some(ref prev) = old_current {
                    if atomic_swap_symlink(&current_link, prev).is_ok() {
                        rolled_back = true;
                    }
                }
                match old_previous {
                    Some(ref prev) => {
                        if atomic_swap_symlink(&previous_link, prev).is_err() {
                            rolled_back = false;
                        }
                    }
                    None => {
                        let _ = fs::remove_file(&previous_link);
                        if fs::symlink_metadata(&previous_link).is_ok() {
                            rolled_back = false;
                        }
                    }
                }
                return Ok(UpdateApplyReport {
                    ok: false,
                    updated: false,
                    version_code: manifest.version_code,
                    version_name: manifest.version_name,
                    sha256: computed_sha,
                    release_dir: Some(release_dir.display().to_string()),
                    current_slot: fs::read_link(&current_link)
                        .ok()
                        .map(|p| p.display().to_string()),
                    previous_slot: fs::read_link(&previous_link)
                        .ok()
                        .map(|p| p.display().to_string()),
                    backup_db_path,
                    restarted: false,
                    rolled_back,
                    error: Some(err),
                });
            }
            return Ok(UpdateApplyReport {
                ok: true,
                updated: true,
                version_code: manifest.version_code,
                version_name: manifest.version_name,
                sha256: computed_sha,
                release_dir: Some(release_dir.display().to_string()),
                current_slot: Some(release_dir.display().to_string()),
                previous_slot: old_current.map(|p| p.display().to_string()),
                backup_db_path,
                restarted: true,
                rolled_back: false,
                error: None,
            });
        }
    }

    Ok(UpdateApplyReport {
        ok: true,
        updated: true,
        version_code: manifest.version_code,
        version_name: manifest.version_name,
        sha256: computed_sha,
        release_dir: Some(release_dir.display().to_string()),
        current_slot: Some(release_dir.display().to_string()),
        previous_slot: old_current.map(|p| p.display().to_string()),
        backup_db_path,
        restarted: false,
        rolled_back: false,
        error: None,
    })
}

pub async fn rollback_local_slot(
    cfg: &SelfUpdateConfig,
    restart: bool,
) -> Result<LocalRollbackReport, String> {
    let current_link = cfg.slots_dir.join("current");
    let previous_link = cfg.slots_dir.join("previous");
    let prev_target = fs::read_link(&previous_link).map_err(|_| {
        format!(
            "no previous slot symlink found at {}",
            previous_link.display()
        )
    })?;
    if !prev_target.exists() {
        return Err(format!(
            "previous slot target does not exist: {}",
            prev_target.display()
        ));
    }
    let old_current = fs::read_link(&current_link).ok();
    atomic_swap_symlink(&current_link, &prev_target)?;
    if let Some(ref old) = old_current {
        if old != &prev_target {
            let _ = atomic_swap_symlink(&previous_link, old);
        }
    }

    let mut restarted = false;
    if restart {
        if let Some(ref cmd) = cfg.restart_cmd {
            let cmd = cmd.clone();
            let res = tokio::task::spawn_blocking(move || run_restart_cmd(&cmd))
                .await
                .map_err(|e| format!("restart join error: {e}"))?;
            if let Err(err) = res {
                match old_current {
                    Some(ref old) => {
                        let _ = atomic_swap_symlink(&current_link, old);
                    }
                    None => {
                        let _ = fs::remove_file(&current_link);
                    }
                }
                let _ = atomic_swap_symlink(&previous_link, &prev_target);
                return Err(err);
            }
            restarted = true;
        }
    }

    Ok(LocalRollbackReport {
        ok: true,
        restored_slot: Some(prev_target.display().to_string()),
        previous_slot: old_current.map(|p| p.display().to_string()),
        restarted,
        error: None,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum AutoUpdateTickOutcome {
    UpToDate {
        check: UpdateCheckReport,
    },
    UpdateAvailableNotApplied {
        check: UpdateCheckReport,
    },
    Applied {
        check: UpdateCheckReport,
        apply: UpdateApplyReport,
    },
}

pub async fn auto_update_tick(
    cfg: &SelfUpdateConfig,
    app_db_path: &Path,
    auto_apply: bool,
    auto_restart: bool,
) -> Result<AutoUpdateTickOutcome, String> {
    let check = check_for_update(cfg).await?;
    if !check.has_update {
        return Ok(AutoUpdateTickOutcome::UpToDate { check });
    }
    if !auto_apply {
        return Ok(AutoUpdateTickOutcome::UpdateAvailableNotApplied { check });
    }
    let apply = apply_update(cfg, app_db_path, auto_restart, false).await?;
    Ok(AutoUpdateTickOutcome::Applied { check, apply })
}

/// Opt-in background self-updater daemon polling `astmora-releases`.
/// Remains completely idle unless `ASTMORA_AUTO_UPDATE_ENABLED=true` or `ASTMORA_AUTO_UPDATE_INTERVAL_SECS > 0`.
pub fn spawn_auto_updater(
    config: ConfigStore,
    app_db_path: PathBuf,
) -> Option<tokio::task::JoinHandle<()>> {
    let interval_secs = config_u64(&config, "ASTMORA_AUTO_UPDATE_INTERVAL_SECS").filter(|&s| s > 0);
    let enabled = config_bool(&config, "ASTMORA_AUTO_UPDATE_ENABLED").unwrap_or(false);
    if !enabled && interval_secs.is_none() {
        return None;
    }

    let base_sleep_secs = interval_secs.unwrap_or(300).max(30);
    let handle = tokio::spawn(async move {
        let mut failure_streak = 0u32;
        loop {
            let backoff_mul = 1u64.checked_shl(failure_streak.min(4)).unwrap_or(16);
            let sleep_secs = base_sleep_secs.saturating_mul(backoff_mul).min(3600);
            tokio::time::sleep(Duration::from_secs(sleep_secs)).await;

            let cfg = SelfUpdateConfig::resolve(&config);
            let auto_apply = config_bool(&config, "ASTMORA_AUTO_UPDATE_APPLY").unwrap_or(false);
            let auto_restart = config_bool(&config, "ASTMORA_AUTO_UPDATE_RESTART").unwrap_or(false);

            match auto_update_tick(&cfg, &app_db_path, auto_apply, auto_restart).await {
                Ok(AutoUpdateTickOutcome::UpToDate { .. }) => {
                    failure_streak = 0;
                }
                Ok(AutoUpdateTickOutcome::UpdateAvailableNotApplied { check }) => {
                    failure_streak = 0;
                    tracing::info!(
                        version_code = check.version_code,
                        version_name = %check.version_name,
                        "new astmora release available (auto-apply disabled)"
                    );
                }
                Ok(AutoUpdateTickOutcome::Applied { check, apply }) => {
                    failure_streak = 0;
                    tracing::info!(
                        updated = apply.updated,
                        version_code = check.version_code,
                        version_name = %check.version_name,
                        restarted = apply.restarted,
                        "background auto-updater processed release"
                    );
                }
                Err(err) => {
                    failure_streak = failure_streak.saturating_add(1);
                    tracing::debug!(%err, failure_streak, "background auto-update check failed");
                }
            }
        }
    });
    Some(handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::UpsertConfigItem;

    #[test]
    fn resolve_reads_unmasked_secret_download_token_and_never_serializes_it() {
        let config = ConfigStore::in_memory().expect("in-memory config store");
        config
            .upsert_item(UpsertConfigItem {
                key: "ASTMORA_RELEASES_DOWNLOAD_TOKEN".to_owned(),
                value: "tok_live_secret_download_12345".to_owned(),
                category: None,
                description: None,
                is_secret: Some(true),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .expect("upsert download token");

        let cfg = SelfUpdateConfig::resolve(&config);
        assert_eq!(
            cfg.download_token.as_deref(),
            Some("tok_live_secret_download_12345")
        );

        let serialized = serde_json::to_value(&cfg).expect("serialize SelfUpdateConfig");
        assert!(serialized.get("download_token").is_none());
    }

    #[derive(Clone)]
    struct MockResp {
        status: &'static str,
        content_type: &'static str,
        body: Vec<u8>,
    }

    impl MockResp {
        fn json(body: Vec<u8>) -> Self {
            Self {
                status: "200 OK",
                content_type: "application/json",
                body,
            }
        }

        fn bytes(body: Vec<u8>) -> Self {
            Self {
                status: "200 OK",
                content_type: "application/octet-stream",
                body,
            }
        }
    }

    struct MockHttp {
        base_url: String,
        seen: std::sync::Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>,
    }

    impl MockHttp {
        async fn start(routes: Vec<(&'static str, MockResp)>) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind mock http");
            let addr = listener.local_addr().expect("mock http addr");
            let routes: std::sync::Arc<std::collections::HashMap<String, MockResp>> =
                std::sync::Arc::new(routes.into_iter().map(|(p, r)| (p.to_owned(), r)).collect());
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen_bg = seen.clone();
            tokio::spawn(async move {
                while let Ok((mut sock, _)) = listener.accept().await {
                    let routes = routes.clone();
                    let seen = seen_bg.clone();
                    tokio::spawn(async move {
                        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                        let mut head = Vec::new();
                        let mut buf = [0u8; 1024];
                        loop {
                            match sock.read(&mut buf).await {
                                Ok(0) => break,
                                Ok(n) => {
                                    head.extend_from_slice(&buf[..n]);
                                    if head.windows(4).any(|w| w == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                                Err(_) => return,
                            }
                        }
                        let text = String::from_utf8_lossy(&head).to_string();
                        let mut lines = text.split("\r\n");
                        let path = lines
                            .next()
                            .unwrap_or_default()
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("/")
                            .split('?')
                            .next()
                            .unwrap_or("/")
                            .to_owned();
                        let mut auth = None;
                        for line in lines {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("authorization") {
                                    auth = Some(v.trim().to_owned());
                                }
                            }
                        }
                        seen.lock().unwrap().push((path.clone(), auth));
                        let resp = routes.get(&path).cloned().unwrap_or(MockResp {
                            status: "404 Not Found",
                            content_type: "text/plain",
                            body: b"not found".to_vec(),
                        });
                        let head = format!(
                            "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            resp.status,
                            resp.content_type,
                            resp.body.len()
                        );
                        let _ = sock.write_all(head.as_bytes()).await;
                        let _ = sock.write_all(&resp.body).await;
                        let _ = sock.flush().await;
                        let _ = sock.shutdown().await;
                    });
                }
            });
            Self {
                base_url: format!("http://{addr}"),
                seen,
            }
        }

        fn requests(&self) -> Vec<(String, Option<String>)> {
            self.seen.lock().unwrap().clone()
        }
    }

    fn sha_of(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hex_digest(hasher)
    }

    fn manifest_body(download_url: &str, sha: &str, size: usize) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "has_update": true,
            "force_update": false,
            "version_code": 10,
            "version_name": "0.2.10",
            "min_required_code": 0,
            "notes": "issue-19 regression",
            "filename": "astmora",
            "size_bytes": size,
            "sha256": sha,
            "download_url": download_url,
        }))
        .expect("serialize manifest")
    }

    fn test_cfg(
        base_url: &str,
        slots_dir: &Path,
        token: Option<&str>,
        bin_name: &str,
        restart_cmd: Option<&str>,
    ) -> SelfUpdateConfig {
        SelfUpdateConfig {
            releases_url: base_url.to_owned(),
            app_slug: "astmora".to_owned(),
            channel: "stable".to_owned(),
            platform: "linux-x64".to_owned(),
            current_version_code: 1,
            current_version_name: "0.1.0".to_owned(),
            download_token: token.map(|t| t.to_owned()),
            slots_dir: slots_dir.to_path_buf(),
            bin_name: bin_name.to_owned(),
            restart_cmd: restart_cmd.map(|c| c.to_owned()),
        }
    }

    fn find_temp_files(root: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(read_dir) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in read_dir.flatten() {
                let path = entry.path();
                let is_dir = fs::symlink_metadata(&path)
                    .map(|m| m.is_dir())
                    .unwrap_or(false);
                if is_dir {
                    stack.push(path);
                    continue;
                }
                let is_temp = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|n| n.contains(".tmp-"))
                    .unwrap_or(false);
                if is_temp {
                    out.push(path);
                }
            }
        }
        out
    }

    #[tokio::test]
    async fn apply_update_does_not_leak_download_token_to_cross_origin_url() {
        let artifact = b"#!/bin/sh\necho v10\n".to_vec();
        let sha = sha_of(&artifact);

        let cross = MockHttp::start(vec![("/artifact", MockResp::bytes(artifact.clone()))]).await;
        let cross_manifest = MockHttp::start(vec![(
            "/api/v1/apps/astmora/latest",
            MockResp::json(manifest_body(
                &format!("{}/artifact", cross.base_url),
                &sha,
                artifact.len(),
            )),
        )])
        .await;

        let tmp = tempfile::tempdir().expect("tempdir");
        let cfg = test_cfg(
            &cross_manifest.base_url,
            tmp.path(),
            Some("tok_live_secret"),
            "astmora",
            None,
        );
        let report = apply_update(&cfg, &tmp.path().join("missing.db"), false, true)
            .await
            .expect("cross-origin apply");
        assert!(report.ok && report.updated);
        let cross_seen = cross.requests();
        assert!(cross_seen.iter().any(|(p, _)| p == "/artifact"));
        assert!(
            cross_seen.iter().all(|(_, auth)| auth.is_none()),
            "download token leaked to cross-origin artifact host: {cross_seen:?}"
        );

        let same = MockHttp::start(vec![
            (
                "/api/v1/apps/astmora/latest",
                MockResp::json(manifest_body("/artifact", &sha, artifact.len())),
            ),
            ("/artifact", MockResp::bytes(artifact.clone())),
        ])
        .await;
        let tmp2 = tempfile::tempdir().expect("tempdir");
        let cfg2 = test_cfg(
            &same.base_url,
            tmp2.path(),
            Some("tok_live_secret"),
            "astmora",
            None,
        );
        let report2 = apply_update(&cfg2, &tmp2.path().join("missing.db"), false, true)
            .await
            .expect("same-origin apply");
        assert!(report2.ok && report2.updated);
        let same_seen = same.requests();
        let artifact_auth = same_seen
            .iter()
            .find(|(p, _)| p == "/artifact")
            .and_then(|(_, auth)| auth.clone());
        assert_eq!(artifact_auth.as_deref(), Some("Bearer tok_live_secret"));
    }

    #[tokio::test]
    async fn apply_update_rejects_oversized_artifact_and_invalid_bin_name_without_leaving_temp_file(
    ) {
        let artifact = vec![b'x'; 4096];
        let sha = sha_of(&artifact);
        let server = MockHttp::start(vec![
            (
                "/api/v1/apps/astmora/latest",
                MockResp::json(manifest_body("/artifact", &sha, artifact.len())),
            ),
            ("/artifact", MockResp::bytes(artifact.clone())),
        ])
        .await;

        let tmp = tempfile::tempdir().expect("tempdir");
        let slots_dir = tmp.path().join("slots");
        let cfg = test_cfg(&server.base_url, &slots_dir, None, "astmora", None);
        let err = apply_update_with_limit(&cfg, &tmp.path().join("missing.db"), false, true, 1024)
            .await
            .expect_err("oversized artifact must be rejected");
        assert!(
            err.contains("exceeded maximum size limit"),
            "unexpected: {err}"
        );
        assert!(
            find_temp_files(&slots_dir).is_empty(),
            "temp artifact leaked after oversize rejection"
        );
        assert!(!slots_dir
            .join("releases")
            .join("v10-0.2.10")
            .join("astmora")
            .exists());

        for bad_name in ["../evil", "a/b", "..", "", "sub\\evil"] {
            let tmp_bad = tempfile::tempdir().expect("tempdir");
            let slots_bad = tmp_bad.path().join("slots");
            let bad_cfg = test_cfg(&server.base_url, &slots_bad, None, bad_name, None);
            let bad_err = apply_update_with_limit(
                &bad_cfg,
                &tmp_bad.path().join("missing.db"),
                false,
                true,
                MAX_ARTIFACT_BYTES,
            )
            .await
            .expect_err("invalid bin_name must be rejected");
            assert!(
                bad_err.contains("release binary name"),
                "unexpected error for {bad_name:?}: {bad_err}"
            );
            assert!(
                find_temp_files(&slots_bad).is_empty(),
                "temp artifact leaked for bin_name {bad_name:?}"
            );
        }
    }

    #[tokio::test]
    async fn apply_update_and_rollback_restore_both_current_and_previous_on_restart_failure() {
        let artifact = b"#!/bin/sh\necho v10\n".to_vec();
        let sha = sha_of(&artifact);
        let server = MockHttp::start(vec![
            (
                "/api/v1/apps/astmora/latest",
                MockResp::json(manifest_body("/artifact", &sha, artifact.len())),
            ),
            ("/artifact", MockResp::bytes(artifact.clone())),
        ])
        .await;

        let tmp = tempfile::tempdir().expect("tempdir");
        let slots_dir = tmp.path().join("slots");
        let v0 = slots_dir.join("releases").join("v0-0.0.1");
        let v1 = slots_dir.join("releases").join("v1-0.1.0");
        fs::create_dir_all(&v0).expect("create v0");
        fs::create_dir_all(&v1).expect("create v1");
        std::os::unix::fs::symlink(&v1, slots_dir.join("current")).expect("link current");
        std::os::unix::fs::symlink(&v0, slots_dir.join("previous")).expect("link previous");

        let cfg = test_cfg(
            &server.base_url,
            &slots_dir,
            None,
            "astmora",
            Some("exit 1"),
        );
        let report = apply_update(&cfg, &tmp.path().join("missing.db"), true, true)
            .await
            .expect("apply returns report");
        assert!(!report.ok, "restart failure must surface ok=false");
        assert!(report.rolled_back, "both slots must be rolled back");
        assert_eq!(fs::read_link(slots_dir.join("current")).unwrap(), v1);
        assert_eq!(fs::read_link(slots_dir.join("previous")).unwrap(), v0);

        let rb_err = rollback_local_slot(&cfg, true)
            .await
            .expect_err("rollback restart failure must error");
        assert!(rb_err.contains("restart_cmd"), "unexpected: {rb_err}");
        assert_eq!(fs::read_link(slots_dir.join("current")).unwrap(), v1);
        assert_eq!(fs::read_link(slots_dir.join("previous")).unwrap(), v0);
        assert!(find_temp_files(&slots_dir).is_empty());
    }
}
