use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
use std::{path::Path, process::Command};

use futures_util::StreamExt;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

const DEFAULT_RELEASES_URL: &str = "https://dl.astmora.ai";
const DEFAULT_APP_SLUG: &str = "astmora";
const DEV_APP_SLUG: &str = "astmora-dev";
const DEFAULT_CHANNEL: &str = "stable";

fn normalize_channel(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dev" | "develop" | "development" | "nightly" | "canary" => "dev",
        _ => "stable",
    }
}

fn default_app_slug_for_channel(channel: &str) -> &'static str {
    if normalize_channel(channel) == "dev" {
        DEV_APP_SLUG
    } else {
        DEFAULT_APP_SLUG
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DesktopUpdateChannelPref {
    channel: String,
}

fn update_channel_pref_path() -> PathBuf {
    crate::hosts_store::resolve_astmora_home().join("desktop-update-channel.json")
}

fn load_persisted_channel() -> Option<String> {
    let raw = std::fs::read_to_string(update_channel_pref_path()).ok()?;
    let pref: DesktopUpdateChannelPref = serde_json::from_str(&raw).ok()?;
    let trimmed = pref.channel.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(normalize_channel(trimmed).to_string())
    }
}

fn save_persisted_channel(channel: &str) -> Result<(), String> {
    let path = update_channel_pref_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建桌面配置目录失败：{e}"))?;
    }
    let payload = serde_json::to_string_pretty(&DesktopUpdateChannelPref {
        channel: normalize_channel(channel).to_string(),
    })
    .map_err(|e| format!("序列化更新通道配置失败：{e}"))?;
    std::fs::write(&path, payload).map_err(|e| format!("写入更新通道配置失败：{e}"))
}

fn detect_platform() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-arm64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
    )))]
    {
        "unsupported"
    }
}

#[derive(Clone, Debug)]
struct UpdateConfig {
    releases_url: String,
    app_slug: String,
    channel: String,
    build_channel: String,
    platform: String,
    current_version_name: String,
    current_version_code: u64,
    download_token: Option<String>,
}

impl UpdateConfig {
    fn resolve() -> Self {
        let releases_url = std::env::var("ASTMORA_RELEASES_URL")
            .or_else(|_| std::env::var("AWB_DESKTOP_UPDATE_BASE_URL"))
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                let compiled = env!("ASTMORA_BUILD_RELEASES_URL").trim().trim_end_matches('/');
                if !compiled.is_empty() {
                    compiled.to_string()
                } else {
                    DEFAULT_RELEASES_URL.to_string()
                }
            });
        let build_channel = normalize_channel(env!("ASTMORA_BUILD_RELEASES_CHANNEL")).to_string();
        let channel = std::env::var("ASTMORA_RELEASES_CHANNEL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| normalize_channel(&s).to_string())
            .or_else(load_persisted_channel)
            .unwrap_or_else(|| {
                if !build_channel.is_empty() {
                    build_channel.clone()
                } else {
                    DEFAULT_CHANNEL.to_string()
                }
            });
        let app_slug = std::env::var("ASTMORA_RELEASES_APP_SLUG")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if channel == build_channel {
                    let compiled = env!("ASTMORA_BUILD_RELEASES_APP_SLUG").trim();
                    if !compiled.is_empty() {
                        return compiled.to_string();
                    }
                }
                default_app_slug_for_channel(&channel).to_string()
            });
        let platform = std::env::var("ASTMORA_RELEASES_PLATFORM")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| detect_platform().to_string());
        let current_version_name = std::env::var("ASTMORA_DESKTOP_CURRENT_VERSION")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| env!("ASTMORA_DESKTOP_VERSION_NAME").to_string());
        let current_version_code = std::env::var("ASTMORA_DESKTOP_CURRENT_CODE")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or_else(|| env!("ASTMORA_DESKTOP_VERSION_CODE").parse::<u64>().unwrap_or(0));
        let download_token = std::env::var("ASTMORA_RELEASES_DOWNLOAD_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        Self {
            releases_url,
            app_slug,
            channel,
            build_channel,
            platform,
            current_version_name,
            current_version_code,
            download_token,
        }
    }

    fn is_channel_switch(&self) -> bool {
        !self.channel.eq_ignore_ascii_case(&self.build_channel)
    }

    fn release_page_url(&self) -> String {
        if self.releases_url.is_empty() {
            return String::new();
        }
        format!("{}/apps/{}", self.releases_url, self.app_slug)
    }

    fn latest_manifest_url(&self) -> Result<Url, String> {
        if let Ok(explicit) = std::env::var("AWB_DESKTOP_UPDATE_MANIFEST_URL") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() {
                return http_url(trimmed, "更新清单地址");
            }
        }
        if self.releases_url.is_empty() {
            return Err("未配置发布平台地址（请设置环境变量 ASTMORA_RELEASES_URL）".to_string());
        }
        let mut url = http_url(&self.releases_url, "发布平台地址")?;
        url.set_path(&format!("/api/v1/apps/{}/latest", self.app_slug));
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("platform", &self.platform);
            pairs.append_pair("channel", &self.channel);
            if self.current_version_code > 0 {
                pairs.append_pair("current_code", &self.current_version_code.to_string());
            }
        }
        Ok(url)
    }
}

#[derive(Clone, Debug, Deserialize)]
struct ReleaseCenterManifest {
    #[serde(default)]
    version_name: String,
    #[serde(default)]
    version_code: u64,
    #[serde(default)]
    download_url: String,
    #[serde(default)]
    filename: String,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    size_bytes: u64,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    force_update: bool,
    #[serde(default)]
    min_required_code: u64,
    #[serde(default)]
    published_at: Option<i64>,
}

#[derive(Clone, Debug)]
struct AvailableUpdate {
    version_name: String,
    version_code: u64,
    notes: String,
    url: Url,
    filename: String,
    sha256: String,
    size_bytes: u64,
    force_update: bool,
    published_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DesktopAppVersion {
    pub version_name: String,
    pub version_code: u64,
    pub platform: String,
    pub channel: String,
    pub build_channel: String,
    pub app_slug: String,
    pub releases_url: String,
    pub release_page_url: String,
    pub tray_installed: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateCheck {
    pub current_version: String,
    pub current_version_code: u64,
    pub latest_version: String,
    pub latest_version_code: u64,
    pub available: bool,
    pub force_update: bool,
    pub channel_switch: bool,
    pub notes: String,
    pub filename: String,
    pub size_bytes: u64,
    pub download_url: String,
    pub platform: String,
    pub channel: String,
    pub build_channel: String,
    pub release_page_url: String,
    pub published_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
struct UpdateProgress {
    stage: &'static str,
    downloaded: u64,
    total: u64,
    percent: u8,
    message: String,
}

fn emit_progress(
    app: &AppHandle,
    stage: &'static str,
    downloaded: u64,
    total: u64,
    message: impl Into<String>,
) {
    let percent = if total > 0 {
        ((downloaded.saturating_mul(100)) / total).min(100) as u8
    } else if matches!(stage, "verifying" | "installing" | "done") {
        100
    } else {
        0
    };
    let _ = app.emit(
        "desktop://update-progress",
        UpdateProgress {
            stage,
            downloaded,
            total,
            percent,
            message: message.into(),
        },
    );
}

fn http_url(value: &str, label: &str) -> Result<Url, String> {
    let url = Url::parse(value.trim()).map_err(|error| format!("{label}格式错误：{error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("{label}仅支持 HTTP(S)"));
    }
    Ok(url)
}

fn normalize_sha256(value: &str) -> Result<String, String> {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized.len() != 64 || !normalized.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("更新文件 SHA-256 格式错误".into());
    }
    Ok(normalized)
}

fn parse_dotted_version(raw: &str) -> Option<Vec<u64>> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    if core.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for seg in core.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(seg.parse::<u64>().ok()?);
    }
    Some(parts)
}

fn is_newer_version(
    current_name: &str,
    current_code: u64,
    remote_name: &str,
    remote_code: u64,
) -> bool {
    if current_code > 0 && remote_code > 0 {
        return remote_code > current_code;
    }
    if let (Some(cur), Some(rem)) = (
        parse_dotted_version(current_name),
        parse_dotted_version(remote_name),
    ) {
        let len = cur.len().max(rem.len());
        for i in 0..len {
            let a = *cur.get(i).unwrap_or(&0);
            let b = *rem.get(i).unwrap_or(&0);
            if b != a {
                return b > a;
            }
        }
        return false;
    }
    !remote_name.trim().is_empty() && remote_name.trim() != current_name.trim()
}

fn sanitize_filename(raw: &str, fallback_version: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let cleaned: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        #[cfg(target_os = "windows")]
        return format!("Astmora-{fallback_version}-x64-setup.exe");
        #[cfg(target_os = "linux")]
        return format!("astmora-{fallback_version}-linux-x86_64.tar.gz");
        #[cfg(target_os = "macos")]
        return format!("Astmora-{fallback_version}-macos.dmg");
        #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
        return format!("astmora-{fallback_version}.update");
    }
    cleaned
}

fn resolve_download_url(manifest_url: &Url, declared: &str) -> Result<Url, String> {
    let trimmed = declared.trim();
    if trimmed.is_empty() {
        return Err("发布清单缺少下载地址".into());
    }
    let parsed = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        http_url(trimmed, "更新文件地址")?
    } else {
        manifest_url
            .join(trimmed)
            .map_err(|error| format!("解析更新文件地址失败：{error}"))?
    };
    // Pin scheme/host/port to the manifest origin so a tampered relative/external URL cannot hijack downloads.
    let mut resolved = manifest_url.clone();
    resolved.set_path(parsed.path());
    resolved.set_query(parsed.query());
    resolved.set_fragment(None);
    Ok(resolved)
}

fn select_release_update(
    manifest_url: &Url,
    manifest: ReleaseCenterManifest,
    current_version_name: &str,
    current_version_code: u64,
    channel_switch: bool,
) -> Result<Option<AvailableUpdate>, String> {
    let remote_name = manifest.version_name.trim();
    if remote_name.is_empty() {
        return Err("发布清单缺少版本号".into());
    }
    let available = channel_switch
        || is_newer_version(
            current_version_name,
            current_version_code,
            remote_name,
            manifest.version_code,
        );
    if !available {
        return Ok(None);
    }

    let resolved_url = resolve_download_url(manifest_url, &manifest.download_url)?;
    let sha256 = normalize_sha256(&manifest.sha256)?;
    let filename = sanitize_filename(
        if manifest.filename.trim().is_empty() {
            resolved_url.path()
        } else {
            &manifest.filename
        },
        remote_name,
    );
    let force_update = manifest.force_update
        || (manifest.min_required_code > 0
            && current_version_code > 0
            && current_version_code < manifest.min_required_code);

    Ok(Some(AvailableUpdate {
        version_name: remote_name.to_string(),
        version_code: manifest.version_code,
        notes: manifest.notes,
        url: resolved_url,
        filename,
        sha256,
        size_bytes: manifest.size_bytes,
        force_update,
        published_at: manifest.published_at,
    }))
}

async fn fetch_latest_manifest(
    cfg: &UpdateConfig,
) -> Result<(Url, ReleaseCenterManifest), String> {
    let manifest_url = cfg.latest_manifest_url()?;
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(20))
        .user_agent("astmora-tauri-updater")
        .build()
        .map_err(|error| format!("创建更新客户端失败：{error}"))?;
    let mut req = client.get(manifest_url.clone());
    if let Some(token) = cfg.download_token.as_deref() {
        req = req.bearer_auth(token);
    }
    let response = req
        .send()
        .await
        .map_err(|error| format!("连接发布平台失败：{error}"))?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(format!("发布平台暂无 {} 平台的发行版本", cfg.platform));
    }
    if !status.is_success() {
        return Err(format!("发布平台响应异常：HTTP {}", status.as_u16()));
    }
    let manifest = response
        .json::<ReleaseCenterManifest>()
        .await
        .map_err(|error| format!("解析发布清单失败：{error}"))?;
    Ok((manifest_url, manifest))
}

#[tauri::command]
pub fn get_desktop_app_version(app: AppHandle) -> DesktopAppVersion {
    let cfg = UpdateConfig::resolve();
    DesktopAppVersion {
        version_name: cfg.current_version_name.clone(),
        version_code: cfg.current_version_code,
        platform: cfg.platform.clone(),
        channel: cfg.channel.clone(),
        build_channel: cfg.build_channel.clone(),
        app_slug: cfg.app_slug.clone(),
        releases_url: cfg.releases_url.clone(),
        release_page_url: cfg.release_page_url(),
        tray_installed: crate::tray::is_installed(&app),
    }
}

#[tauri::command]
pub fn set_desktop_update_channel(
    app: AppHandle,
    channel: String,
) -> Result<DesktopAppVersion, String> {
    let normalized = match channel.trim().to_ascii_lowercase().as_str() {
        "stable" => "stable",
        "dev" => "dev",
        other => {
            return Err(format!(
                "不支持的更新通道 '{other}'，仅支持 stable（正式版）或 dev（开发版）"
            ));
        }
    };
    save_persisted_channel(normalized)?;
    Ok(get_desktop_app_version(app))
}

#[tauri::command]
pub async fn check_for_update() -> Result<UpdateCheck, String> {
    let cfg = UpdateConfig::resolve();
    let (manifest_url, manifest) = fetch_latest_manifest(&cfg).await?;
    let latest_version_name = if manifest.version_name.trim().is_empty() {
        cfg.current_version_name.clone()
    } else {
        manifest.version_name.trim().to_string()
    };
    let latest_version_code = manifest.version_code;
    let fallback_notes = manifest.notes.clone();
    let fallback_published_at = manifest.published_at;
    let release_page_url = cfg.release_page_url();
    let channel_switch = cfg.is_channel_switch();

    match select_release_update(
        &manifest_url,
        manifest,
        &cfg.current_version_name,
        cfg.current_version_code,
        channel_switch,
    )? {
        Some(update) => Ok(UpdateCheck {
            current_version: cfg.current_version_name,
            current_version_code: cfg.current_version_code,
            latest_version: update.version_name,
            latest_version_code: update.version_code,
            available: true,
            force_update: update.force_update,
            channel_switch,
            notes: update.notes,
            filename: update.filename,
            size_bytes: update.size_bytes,
            download_url: update.url.to_string(),
            platform: cfg.platform,
            channel: cfg.channel,
            build_channel: cfg.build_channel,
            release_page_url,
            published_at: update.published_at,
        }),
        None => Ok(UpdateCheck {
            current_version: cfg.current_version_name,
            current_version_code: cfg.current_version_code,
            latest_version: latest_version_name,
            latest_version_code,
            available: false,
            force_update: false,
            channel_switch: false,
            notes: fallback_notes,
            filename: String::new(),
            size_bytes: 0,
            download_url: String::new(),
            platform: cfg.platform,
            channel: cfg.channel,
            build_channel: cfg.build_channel,
            release_page_url,
            published_at: fallback_published_at,
        }),
    }
}

async fn download_update(
    app: &AppHandle,
    cfg: &UpdateConfig,
    update: &AvailableUpdate,
) -> Result<PathBuf, String> {
    let update_dir = std::env::temp_dir().join("astmora-updates");
    tokio::fs::create_dir_all(&update_dir)
        .await
        .map_err(|error| format!("创建更新目录失败：{error}"))?;
    let final_path = update_dir.join(&update.filename);
    let partial_path = update_dir.join(format!("{}.part", update.filename));

    emit_progress(app, "downloading", 0, update.size_bytes, "正在连接下载服务器...");

    let client = Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(600))
        .user_agent("astmora-tauri-updater")
        .build()
        .map_err(|error| format!("创建下载客户端失败：{error}"))?;
    let mut req = client.get(update.url.clone());
    if let Some(token) = cfg.download_token.as_deref() {
        req = req.bearer_auth(token);
    }
    let response = req
        .send()
        .await
        .map_err(|error| format!("下载更新失败：{error}"))?
        .error_for_status()
        .map_err(|error| format!("更新下载响应异常：{error}"))?;
    let total_bytes = response.content_length().unwrap_or(update.size_bytes);
    let mut stream = response.bytes_stream();
    let mut file = tokio::fs::File::create(&partial_path)
        .await
        .map_err(|error| format!("创建更新文件失败：{error}"))?;
    let mut downloaded = 0_u64;
    let mut hasher = Sha256::new();
    let mut last_emit = Instant::now();

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| format!("读取更新数据失败：{error}"))?;
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|error| format!("写入更新文件失败：{error}"))?;
        if last_emit.elapsed() >= Duration::from_millis(120) {
            emit_progress(app, "downloading", downloaded, total_bytes, "正在下载更新包...");
            last_emit = Instant::now();
        }
    }
    file.flush()
        .await
        .map_err(|error| format!("刷新更新文件失败：{error}"))?;
    drop(file);

    emit_progress(app, "verifying", downloaded, total_bytes, "正在校验 SHA-256 完整性...");

    if update.size_bytes > 0 && downloaded != update.size_bytes {
        let _ = tokio::fs::remove_file(&partial_path).await;
        return Err(format!(
            "更新文件大小不一致：预期 {} 字节，实际 {} 字节",
            update.size_bytes, downloaded
        ));
    }
    let actual_sha256 = format!("{:x}", hasher.finalize());
    if actual_sha256 != update.sha256 {
        let _ = tokio::fs::remove_file(&partial_path).await;
        return Err("更新文件 SHA-256 校验失败，已中止安装".into());
    }

    let _ = tokio::fs::remove_file(&final_path).await;
    tokio::fs::rename(&partial_path, &final_path)
        .await
        .map_err(|error| format!("写入最终更新文件失败：{error}"))?;
    Ok(final_path)
}

#[cfg(target_os = "windows")]
fn powershell_literal(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "''")
}

#[cfg(target_os = "windows")]
fn launch_replacement(downloaded: &Path) -> Result<(), String> {
    let lower_name = downloaded
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // Standard Astmora Release Center Windows artifact is an NSIS installer (*-setup.exe).
    // Launching it directly runs the full Desktop + Server + CLI upgrade and auto-restarts Astmora.
    if lower_name.contains("setup") || lower_name.contains("installer") {
        Command::new(downloaded)
            .spawn()
            .map_err(|error| format!("启动安装程序失败：{error}"))?;
        return Ok(());
    }

    let current_exe =
        std::env::current_exe().map_err(|error| format!("定位当前程序失败：{error}"))?;
    let script_path = downloaded
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("apply-tauri-update.ps1");
    let source = powershell_literal(downloaded);
    let target = powershell_literal(&current_exe);
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
$source = '{source}'
$target = '{target}'
Start-Sleep -Milliseconds 900
$updated = $false
for ($attempt = 0; $attempt -lt 90; $attempt++) {{
  try {{
    Copy-Item -LiteralPath $source -Destination $target -Force
    $updated = $true
    break
  }} catch {{
    Start-Sleep -Milliseconds 500
  }}
}}
if (-not $updated) {{ exit 1 }}
Start-Process -FilePath $target
Remove-Item -LiteralPath $source -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
"#
    );
    std::fs::write(&script_path, script).map_err(|error| format!("创建更新脚本失败：{error}"))?;
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .spawn()
        .map_err(|error| format!("启动更新脚本失败：{error}"))?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn shell_literal(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn is_dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".astmora-update-probe-{}", std::process::id()));
    if std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok()
    {
        let _ = std::fs::remove_file(&probe);
        true
    } else {
        false
    }
}

#[cfg(target_os = "linux")]
fn launch_tarball_install(downloaded: &Path) -> Result<(), String> {
    let install_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .filter(|dir| is_dir_writable(dir))
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".local").join("bin")
        });

    let script_path = downloaded
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("apply-tarball-update.sh");
    let archive = shell_literal(downloaded);
    let target_dir = shell_literal(&install_dir);
    let script = format!(
        r#"#!/bin/sh
set -eu
archive={archive}
install_dir={target_dir}
pid={pid}

for _ in $(seq 1 120); do
  if ! kill -0 "$pid" 2>/dev/null; then break; fi
  sleep 0.5
done

stage="$(mktemp -d "${{TMPDIR:-/tmp}}/astmora-update-XXXXXX")"
cleanup() {{
  rm -rf -- "$stage"
}}
trap cleanup EXIT

tar -xzf "$archive" -C "$stage"
installer="$(find "$stage" -maxdepth 2 -type f -name install.sh | head -n 1)"
if [ -n "$installer" ]; then
  ASTMORA_INSTALL_DIR="$install_dir" sh "$installer" >/dev/null 2>&1
else
  desktop_bin="$(find "$stage" -maxdepth 2 -type f -name astmora-desktop | head -n 1)"
  [ -n "$desktop_bin" ] || exit 1
  mkdir -p "$install_dir"
  install -m 755 "$desktop_bin" "$install_dir/astmora-desktop"
fi

rm -f -- "$archive" "$0"
nohup "$install_dir/astmora-desktop" >/dev/null 2>&1 &
"#,
        pid = std::process::id()
    );
    std::fs::write(&script_path, script).map_err(|error| format!("创建更新脚本失败：{error}"))?;
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(&script_path)
        .map_err(|error| format!("读取更新脚本权限失败：{error}"))?
        .permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(&script_path, permissions)
        .map_err(|error| format!("设置更新脚本权限失败：{error}"))?;
    Command::new("/bin/sh")
        .arg(&script_path)
        .spawn()
        .map_err(|error| format!("启动更新脚本失败：{error}"))?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn current_appimage() -> Result<PathBuf, String> {
    let path = std::env::var_os("APPIMAGE")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "当前程序不是从 AppImage 启动，请安装 AppImage 或使用 tar.gz 包更新".to_string())?;
    if !path.is_file() {
        return Err(format!("当前 AppImage 文件不存在：{}", path.display()));
    }
    let path = path
        .canonicalize()
        .map_err(|error| format!("定位当前 AppImage 失败：{error}"))?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .map_err(|error| format!("当前 AppImage 没有写入权限：{error}"))?;
    let parent = path
        .parent()
        .ok_or_else(|| "当前 AppImage 缺少父目录".to_string())?;
    if !is_dir_writable(parent) {
        return Err("AppImage 所在目录没有替换权限".into());
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
fn launch_replacement(downloaded: &Path) -> Result<(), String> {
    let lower_name = downloaded
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if lower_name.ends_with(".tar.gz") || lower_name.ends_with(".tgz") {
        return launch_tarball_install(downloaded);
    }

    let target = current_appimage()?;
    let script_path = downloaded
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("apply-tauri-update.sh");
    let source = shell_literal(downloaded);
    let target = shell_literal(&target);
    let script = format!(
        r#"#!/bin/sh
set -u
source={source}
target={target}
backup="$target.bak"
pid={pid}

for attempt in $(seq 1 120); do
  if ! kill -0 "$pid" 2>/dev/null; then break; fi
  sleep 0.5
done
if kill -0 "$pid" 2>/dev/null; then exit 1; fi

rm -f -- "$backup"
cp -p -- "$target" "$backup" || exit 1
chmod --reference="$target" "$source" 2>/dev/null || chmod +x "$source" || exit 1
mv -f -- "$source" "$target" || {{ mv -f -- "$backup" "$target"; exit 1; }}
chmod +x "$target" || {{ mv -f -- "$backup" "$target"; exit 1; }}

nohup "$target" >/dev/null 2>&1 &
new_pid=$!
sleep 2
if kill -0 "$new_pid" 2>/dev/null; then
  rm -f -- "$backup" "$0"
  exit 0
fi

mv -f -- "$backup" "$target" || exit 1
chmod +x "$target"
nohup "$target" >/dev/null 2>&1 &
exit 1
"#,
        pid = std::process::id()
    );
    std::fs::write(&script_path, script).map_err(|error| format!("创建更新脚本失败：{error}"))?;
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(&script_path)
        .map_err(|error| format!("读取更新脚本权限失败：{error}"))?
        .permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(&script_path, permissions)
        .map_err(|error| format!("设置更新脚本权限失败：{error}"))?;
    Command::new("/bin/sh")
        .arg(&script_path)
        .spawn()
        .map_err(|error| format!("启动更新脚本失败：{error}"))?;
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn detect_macos_app_bundle_from_exe(exe: &Path) -> Option<PathBuf> {
    // .../Astmora.app/Contents/MacOS/astmora-desktop-tauri -> .../Astmora.app
    let macos_dir = exe.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let bundle_dir = contents_dir.parent()?;
    if bundle_dir.extension()?.to_str()?.eq_ignore_ascii_case("app") {
        Some(bundle_dir.to_path_buf())
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn launch_replacement(downloaded: &Path) -> Result<(), String> {
    let target_app = std::env::current_exe()
        .ok()
        .and_then(|exe| detect_macos_app_bundle_from_exe(&exe))
        .unwrap_or_else(|| PathBuf::from("/Applications/Astmora.app"));

    if let Some(parent) = target_app.parent()
        && !is_dir_writable(parent)
    {
        // Fallback: open the downloaded DMG/archive in Finder so the user can drag-install with admin prompt.
        let _ = Command::new("open").arg(downloaded).spawn();
        return Err(format!(
            "目录 {} 没有写入权限，已在访达中打开安装包请手动拖拽安装",
            parent.display()
        ));
    }

    let script_path = downloaded
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"))
        .join("apply-macos-update.sh");
    let source = shell_literal(downloaded);
    let target = shell_literal(&target_app);
    let script = format!(
        r#"#!/bin/sh
set -eu
source={source}
target={target}
backup="${{target}}.bak"
pid={pid}

for _ in $(seq 1 120); do
  if ! kill -0 "$pid" 2>/dev/null; then break; fi
  sleep 0.5
done

stage="$(mktemp -d "${{TMPDIR:-/tmp}}/astmora-macos-update-XXXXXX")"
mount_dir=""
cleanup() {{
  if [ -n "$mount_dir" ]; then
    hdiutil detach "$mount_dir" -quiet 2>/dev/null || hdiutil detach "$mount_dir" -force -quiet 2>/dev/null || true
  fi
  rm -rf -- "$stage"
}}
trap cleanup EXIT

case "$(printf '%s' "$source" | tr '[:upper:]' '[:lower:]')" in
  *.dmg)
    mount_dir="$stage/mnt"
    mkdir -p "$mount_dir"
    hdiutil attach "$source" -nobrowse -readonly -mountpoint "$mount_dir" -quiet
    new_app="$(find "$mount_dir" -maxdepth 2 -type d -name '*.app' | head -n 1)"
    ;;
  *.tar.gz|*.tgz)
    tar -xzf "$source" -C "$stage"
    new_app="$(find "$stage" -maxdepth 3 -type d -name '*.app' | head -n 1)"
    ;;
  *.zip)
    ditto -x -k "$source" "$stage"
    new_app="$(find "$stage" -maxdepth 3 -type d -name '*.app' | head -n 1)"
    ;;
  *)
    open "$source"
    rm -f -- "$0"
    exit 0
    ;;
esac

[ -n "${{new_app:-}}" ] || exit 1
rm -rf -- "$backup"
if [ -d "$target" ]; then
  mv -f -- "$target" "$backup"
fi
if ditto "$new_app" "$target"; then
  xattr -dr com.apple.quarantine "$target" 2>/dev/null || true
  rm -rf -- "$backup" "$source" "$0"
  open -n "$target"
  exit 0
else
  rm -rf -- "$target"
  if [ -d "$backup" ]; then
    mv -f -- "$backup" "$target"
  fi
  exit 1
fi
"#,
        pid = std::process::id()
    );
    std::fs::write(&script_path, script).map_err(|error| format!("创建 macOS 更新脚本失败：{error}"))?;
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(&script_path)
        .map_err(|error| format!("读取更新脚本权限失败：{error}"))?
        .permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(&script_path, permissions)
        .map_err(|error| format!("设置更新脚本权限失败：{error}"))?;
    Command::new("/bin/sh")
        .arg(&script_path)
        .spawn()
        .map_err(|error| format!("启动 macOS 更新脚本失败：{error}"))?;
    Ok(())
}

#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    let cfg = UpdateConfig::resolve();
    emit_progress(&app, "checking", 0, 0, "正在获取最新发行清单...");
    let (manifest_url, manifest) = match fetch_latest_manifest(&cfg).await {
        Ok(val) => val,
        Err(err) => {
            emit_progress(&app, "error", 0, 0, err.clone());
            return Err(err);
        }
    };
    let update = match select_release_update(
        &manifest_url,
        manifest,
        &cfg.current_version_name,
        cfg.current_version_code,
        cfg.is_channel_switch(),
    ) {
        Ok(Some(u)) => u,
        Ok(None) => return Err("当前已是最新版本".into()),
        Err(err) => {
            emit_progress(&app, "error", 0, 0, err.clone());
            return Err(err);
        }
    };

    let downloaded = match download_update(&app, &cfg, &update).await {
        Ok(path) => path,
        Err(err) => {
            emit_progress(&app, "error", 0, update.size_bytes, err.clone());
            return Err(err);
        }
    };

    emit_progress(
        &app,
        "installing",
        update.size_bytes,
        update.size_bytes,
        "正在启动安装并重启 Astmora...",
    );

    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    {
        if let Err(err) = launch_replacement(&downloaded) {
            emit_progress(&app, "error", update.size_bytes, update.size_bytes, err.clone());
            return Err(err);
        }
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(450)).await;
            app.exit(0);
        });
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        let _ = downloaded;
        Err("当前系统暂不支持自动安装，请前往发布页手动下载".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest(version_name: &str, version_code: u64) -> ReleaseCenterManifest {
        ReleaseCenterManifest {
            version_name: version_name.into(),
            version_code,
            download_url: "https://stale.example/dl/astmora/stable/2026120406/windows-x64/Astmora-1.0.20261204.6-x64-setup.exe".into(),
            filename: "Astmora-1.0.20261204.6-x64-setup.exe".into(),
            sha256: "ab".repeat(32),
            size_bytes: 42_000,
            notes: "支持系统托盘与应用内检查更新".into(),
            force_update: false,
            min_required_code: 0,
            published_at: Some(1_796_350_802),
        }
    }

    #[test]
    fn selects_only_newer_version_code_and_pins_download_origin() {
        let manifest_url = Url::parse(
            "https://releases.example.com/api/v1/apps/astmora/latest?platform=windows-x64&channel=stable",
        )
        .unwrap();

        assert!(
            select_release_update(
                &manifest_url,
                sample_manifest("1.0.20261204.5", 2026120405),
                "1.0.20261204.5",
                2026120405,
                false,
            )
            .unwrap()
            .is_none()
        );

        // Switching channel (e.g. dev -> stable) must allow installing target channel even when version_code <= current.
        let switched = select_release_update(
            &manifest_url,
            sample_manifest("1.0.20261204.5", 2026120405),
            "1.0.20261204.9-dev",
            2026120409,
            true,
        )
        .unwrap()
        .unwrap();
        assert_eq!(switched.version_name, "1.0.20261204.5");

        let update = select_release_update(
            &manifest_url,
            sample_manifest("1.0.20261204.6", 2026120406),
            "1.0.20261204.5",
            2026120405,
            false,
        )
        .unwrap()
        .unwrap();

        assert_eq!(update.version_name, "1.0.20261204.6");
        assert_eq!(update.version_code, 2026120406);
        assert_eq!(update.url.host_str(), Some("releases.example.com"));
        assert_eq!(update.url.port_or_known_default(), Some(443));
        assert_eq!(
            update.url.path(),
            "/dl/astmora/stable/2026120406/windows-x64/Astmora-1.0.20261204.6-x64-setup.exe"
        );
    }

    #[test]
    fn compares_four_part_dotted_versions_when_version_code_missing() {
        assert!(is_newer_version("1.0.20261204.5", 0, "1.0.20261204.6", 0));
        assert!(!is_newer_version("1.0.20261204.6", 0, "1.0.20261204.6", 0));
        assert!(!is_newer_version("1.0.20261204.6", 0, "1.0.20261204.5", 0));
        assert!(is_newer_version("0.3.24", 0, "1.0.20261204.5", 0));
    }

    #[test]
    fn rejects_invalid_sha256_and_computes_force_update_from_min_required_code() {
        let manifest_url =
            Url::parse("https://releases.example.com/api/v1/apps/astmora/latest").unwrap();

        let mut bad = sample_manifest("1.0.20261204.6", 2026120406);
        bad.sha256 = "not-a-sha".into();
        assert!(
            select_release_update(&manifest_url, bad, "1.0.20261204.5", 2026120405, false).is_err()
        );

        let mut forced = sample_manifest("1.0.20261204.6", 2026120406);
        forced.min_required_code = 2026120406;
        let update =
            select_release_update(&manifest_url, forced, "1.0.20261204.5", 2026120405, false)
                .unwrap()
                .unwrap();
        assert!(update.force_update);
    }

    #[test]
    fn resolves_relative_download_url() {
        let manifest_url =
            Url::parse("https://releases.example.com/api/v1/apps/astmora/latest").unwrap();
        let mut manifest = sample_manifest("1.0.20261204.6", 2026120406);
        manifest.download_url =
            "/dl/astmora/stable/2026120406/linux-x64/astmora-1.0.20261204.6-linux-x86_64.tar.gz"
                .into();
        manifest.filename = "astmora-1.0.20261204.6-linux-x86_64.tar.gz".into();
        let update =
            select_release_update(&manifest_url, manifest, "1.0.20261204.5", 2026120405, false)
                .unwrap()
                .unwrap();
        assert_eq!(
            update.url.as_str(),
            "https://releases.example.com/dl/astmora/stable/2026120406/linux-x64/astmora-1.0.20261204.6-linux-x86_64.tar.gz"
        );
    }

    #[test]
    fn detects_macos_app_bundle_from_executable_path() {
        let exe = Path::new("/Applications/Astmora.app/Contents/MacOS/astmora-desktop-tauri");
        assert_eq!(
            detect_macos_app_bundle_from_exe(exe),
            Some(PathBuf::from("/Applications/Astmora.app"))
        );
        assert_eq!(
            detect_macos_app_bundle_from_exe(Path::new("/usr/local/bin/astmora-desktop")),
            None
        );
    }
}
