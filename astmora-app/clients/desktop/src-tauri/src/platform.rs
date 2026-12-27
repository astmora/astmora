use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use std::{
    io::Read,
    sync::{Mutex, OnceLock},
};

#[cfg(target_os = "windows")]
use std::time::Duration;

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
use std::process::Command;

use chrono::Local;
use directories::ProjectDirs;
#[cfg(target_os = "windows")]
use image::RgbaImage;

#[derive(Debug)]
pub enum ClipboardContent {
    Text(String),
    Image(PathBuf),
    Empty,
}

#[derive(Debug, Clone)]
pub struct ClipboardImageBytes {
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub file_name: String,
}

const MAX_CLIPBOARD_IMAGE_BYTES: usize = 16 * 1024 * 1024;

fn app_data_dir() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("AWB_DESKTOP_DATA_DIR") {
        return Ok(PathBuf::from(path));
    }
    ProjectDirs::from("ai", "astmora", "Astmora")
        .map(|dirs| dirs.data_local_dir().to_path_buf())
        .ok_or_else(|| "定位桌面应用数据目录失败".to_string())
}

fn screenshot_path(prefix: &str) -> Result<PathBuf, String> {
    let directory = app_data_dir()?.join("screenshots");
    std::fs::create_dir_all(&directory).map_err(|error| format!("创建截图目录失败：{error}"))?;
    Ok(directory.join(format!(
        "{prefix}-{}.png",
        Local::now().format("%Y%m%d-%H%M%S-%3f")
    )))
}

#[cfg(target_os = "windows")]
#[derive(Debug)]
pub struct CapturedScreen {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

#[cfg(target_os = "windows")]
pub fn capture_monitor_background(x: i32, y: i32) -> Result<CapturedScreen, String> {
    let monitor =
        xcap::Monitor::from_point(x, y).map_err(|error| format!("定位截图显示器失败：{error}"))?;
    let image = monitor
        .capture_image()
        .map_err(|error| format!("捕获屏幕失败：{error}"))?;
    let width = image.width();
    let height = image.height();
    let path = screenshot_path("screen")?;
    image
        .save(&path)
        .map_err(|error| format!("保存屏幕背景失败：{error}"))?;
    Ok(CapturedScreen {
        path,
        width,
        height,
    })
}

#[cfg(target_os = "windows")]
pub fn crop_screenshot(
    source: &Path,
    x_ratio: f64,
    y_ratio: f64,
    width_ratio: f64,
    height_ratio: f64,
) -> Result<PathBuf, String> {
    if ![x_ratio, y_ratio, width_ratio, height_ratio]
        .iter()
        .all(|value| value.is_finite())
        || width_ratio <= 0.0
        || height_ratio <= 0.0
    {
        return Err("截图区域无效".into());
    }
    let image = image::open(source)
        .map_err(|error| format!("读取截图背景失败：{error}"))?
        .to_rgba8();
    let image_width = image.width();
    let image_height = image.height();
    let x = (x_ratio.clamp(0.0, 1.0) * f64::from(image_width)).floor() as u32;
    let y = (y_ratio.clamp(0.0, 1.0) * f64::from(image_height)).floor() as u32;
    let end_x = ((x_ratio + width_ratio).clamp(0.0, 1.0) * f64::from(image_width)).ceil() as u32;
    let end_y = ((y_ratio + height_ratio).clamp(0.0, 1.0) * f64::from(image_height)).ceil() as u32;
    let width = end_x.saturating_sub(x).min(image_width.saturating_sub(x));
    let height = end_y.saturating_sub(y).min(image_height.saturating_sub(y));
    if width < 2 || height < 2 {
        return Err("截图区域过小".into());
    }
    let cropped = image::imageops::crop_imm(&image, x, y, width, height).to_image();
    let path = screenshot_path("region")?;
    cropped
        .save(&path)
        .map_err(|error| format!("保存截图失败：{error}"))?;
    Ok(path)
}

pub fn copy_png_to_clipboard(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        use std::io::Write;
        use std::process::Stdio;
        use wl_clipboard_rs::copy::{MimeType, Options, Source};

        let bytes = std::fs::read(path).map_err(|error| format!("读取截图失败：{error}"))?;
        // Prefer `wl-copy` when installed because it forks a tiny background Wayland offer
        // daemon so the clipboard survives even if invoked from a short-lived CLI trigger.
        if let Ok(mut child) = Command::new("wl-copy")
            .args(["--type", "image/png"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take()
                && stdin.write_all(&bytes).is_ok()
            {
                drop(stdin);
                if child.wait().is_ok_and(|s| s.success()) {
                    return Ok(());
                }
            } else {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if Options::new()
            .copy(
                Source::Bytes(bytes.into_boxed_slice()),
                MimeType::Specific("image/png".to_owned()),
            )
            .is_ok()
        {
            return Ok(());
        }
    }

    use std::borrow::Cow;

    let image = image::open(path)
        .map_err(|error| format!("读取截图失败：{error}"))?
        .to_rgba8();
    let width = image.width() as usize;
    let height = image.height() as usize;
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| format!("访问剪贴板失败：{error}"))?;
    clipboard
        .set_image(arboard::ImageData {
            width,
            height,
            bytes: Cow::Owned(image.into_raw()),
        })
        .map_err(|error| format!("复制截图失败：{error}"))
}

pub fn capture_region_interactive_detailed()
-> Result<Option<crate::screenshot_engine::OverlayResult>, String> {
    use crate::screenshot_engine::{OverlayOutcomeAction, OverlayResult};

    let path = screenshot_path("region")?;

    #[cfg(target_os = "windows")]
    {
        match crate::windows_screenshot::capture_frozen_overlay(&path) {
            Ok(Some(meta)) => {
                if meta.action == OverlayOutcomeAction::ColorPicked {
                    if let Some(ref hex) = meta.color_hex {
                        let _ = write_clipboard_text(hex.clone());
                    }
                } else if let Some(ref img_path) = meta.path {
                    let _ = copy_png_to_clipboard(img_path);
                }
                return Ok(Some(meta));
            }
            Ok(None) => return Ok(None),
            Err(err) => {
                eprintln!("[screenshot] native Win32 frozen overlay fallback: {err}");
                let fallback = capture_windows_region(&path)?;
                if let Some(ref p) = fallback {
                    let _ = copy_png_to_clipboard(p);
                }
                return Ok(fallback.map(|p| OverlayResult {
                    action: OverlayOutcomeAction::Complete,
                    path: Some(p),
                    saved_path: None,
                    color_hex: None,
                }));
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(exe) = std::env::current_exe() {
            match Command::new(&exe)
                .arg("--native-screenshot-overlay")
                .arg(&path)
                .output()
            {
                Ok(out) => match out.status.code() {
                    Some(0) => {
                        let line = String::from_utf8_lossy(&out.stdout);
                        let trimmed = line.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
                        if let Ok(meta) = serde_json::from_str::<OverlayResult>(trimmed) {
                            if meta.action == OverlayOutcomeAction::ColorPicked {
                                if let Some(ref hex) = meta.color_hex {
                                    let _ = write_clipboard_text(hex.clone());
                                }
                                return Ok(Some(meta));
                            }
                            if let Some(ref img_path) = meta.path
                                && nonempty_file(img_path)
                            {
                                let _ = copy_png_to_clipboard(img_path);
                                return Ok(Some(meta));
                            }
                        }
                        if nonempty_file(&path) {
                            let _ = copy_png_to_clipboard(&path);
                            return Ok(Some(OverlayResult {
                                action: OverlayOutcomeAction::Complete,
                                path: Some(path),
                                saved_path: None,
                                color_hex: None,
                            }));
                        }
                    }
                    Some(1) => return Ok(None),
                    other => {
                        let err = String::from_utf8_lossy(&out.stderr);
                        eprintln!(
                            "[screenshot] native Linux frozen overlay fallback (exit {other:?}): {}",
                            err.trim()
                        );
                    }
                },
                Err(err) => {
                    eprintln!("[screenshot] failed to spawn native overlay helper: {err}");
                }
            }
        }
        let fallback = capture_linux_region(&path)?;
        if let Some(ref p) = fallback {
            let _ = copy_png_to_clipboard(p);
        }
        return Ok(fallback.map(|p| OverlayResult {
            action: OverlayOutcomeAction::Complete,
            path: Some(p),
            saved_path: None,
            color_hex: None,
        }));
    }

    #[cfg(target_os = "macos")]
    {
        let status = Command::new("screencapture")
            .args(["-i", "-x"])
            .arg(&path)
            .status()
            .map_err(|error| format!("启动截图工具失败：{error}"))?;
        if status.success() && nonempty_file(&path) {
            let _ = copy_png_to_clipboard(&path);
            return Ok(Some(OverlayResult {
                action: OverlayOutcomeAction::Complete,
                path: Some(path),
                saved_path: None,
                color_hex: None,
            }));
        }
        return Ok(None);
    }

    #[allow(unreachable_code)]
    Err("当前系统暂未接入区域截图".into())
}

pub fn capture_region_interactive() -> Result<Option<PathBuf>, String> {
    Ok(capture_region_interactive_detailed()?.and_then(|meta| meta.path))
}

pub fn read_clipboard() -> Result<ClipboardContent, String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| format!("访问剪贴板失败：{error}"))?;
    if let Ok(image) = clipboard.get_image() {
        let directory = app_data_dir()?.join("clipboard");
        std::fs::create_dir_all(&directory)
            .map_err(|error| format!("创建剪贴板目录失败：{error}"))?;
        let path = directory.join(format!(
            "clipboard-{}-{}x{}.png",
            Local::now().format("%Y%m%d-%H%M%S-%3f"),
            image.width,
            image.height
        ));
        save_rgba_png(&path, image.width, image.height, image.bytes.as_ref())?;
        return Ok(ClipboardContent::Image(path));
    }
    if let Ok(text) = clipboard.get_text()
        && !text.trim().is_empty()
    {
        return Ok(ClipboardContent::Text(text));
    }
    Ok(ClipboardContent::Empty)
}

fn read_arboard_clipboard_text() -> Result<Option<String>, String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| format!("访问剪贴板失败：{error}"))?;
    match clipboard.get_text() {
        Ok(text) if !text.trim().is_empty() => Ok(Some(text)),
        Ok(_) => Ok(None),
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(error) => Err(format!("读取剪贴板文本失败：{error}")),
    }
}

fn write_arboard_clipboard_text(text: String) -> Result<(), String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| format!("访问剪贴板失败：{error}"))?;
    clipboard
        .set_text(text)
        .map_err(|error| format!("写入剪贴板文本失败：{error}"))
}

#[cfg(target_os = "linux")]
#[derive(Debug, Default)]
struct LinuxClipboardTextMonitor {
    initialized: bool,
    x11: Option<String>,
    wayland: Option<String>,
    emitted: Option<String>,
}

#[cfg(target_os = "linux")]
impl LinuxClipboardTextMonitor {
    fn observe(&mut self, x11: Option<String>, wayland: Option<String>) -> Option<String> {
        if !self.initialized {
            self.initialized = true;
            self.x11 = x11.clone();
            self.wayland = wayland.clone();
            self.emitted = wayland.or(x11);
            return self.emitted.clone();
        }

        let x11_changed = x11 != self.x11;
        let wayland_changed = wayland != self.wayland;
        let next = match (x11_changed, wayland_changed) {
            (true, false) => x11.clone(),
            (false, true) => wayland.clone(),
            (true, true) if x11 == wayland => x11.clone(),
            (true, true) if wayland == self.emitted => x11.clone(),
            (true, true) if x11 == self.emitted => wayland.clone(),
            (true, true) => wayland.clone().or_else(|| x11.clone()),
            (false, false) => None,
        };

        self.x11 = x11;
        self.wayland = wayland;
        if self.x11.is_none() && self.wayland.is_none() {
            // Clipboard is empty or currently holds non-text content (e.g. image/png);
            // do not return stale previously cached text.
            self.emitted = None;
        } else if next.as_ref().is_some_and(|text| !text.trim().is_empty()) {
            self.emitted = next;
        }
        self.emitted.clone()
    }
}

#[cfg(target_os = "linux")]
static LINUX_CLIPBOARD_TEXT_MONITOR: OnceLock<Mutex<LinuxClipboardTextMonitor>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn read_wayland_clipboard_text() -> Result<Option<String>, String> {
    use wl_clipboard_rs::paste::{
        ClipboardType, Error as WaylandClipboardError, MimeType, Seat, get_contents,
    };

    let (mut pipe, _) =
        match get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Text) {
            Ok(contents) => contents,
            Err(
                WaylandClipboardError::ClipboardEmpty
                | WaylandClipboardError::NoMimeType
                | WaylandClipboardError::NoSeats,
            ) => return Ok(None),
            Err(error) => return Err(format!("读取 Wayland 剪贴板失败：{error}")),
        };
    let mut text = String::new();
    pipe.read_to_string(&mut text)
        .map_err(|error| format!("读取 Wayland 剪贴板文本失败：{error}"))?;
    Ok((!text.trim().is_empty()).then_some(text))
}

#[cfg(target_os = "linux")]
fn write_wayland_clipboard_text(text: String) -> Result<(), String> {
    use wl_clipboard_rs::copy::{MimeType, Options, Source};

    Options::new()
        .copy(
            Source::Bytes(text.into_bytes().into_boxed_slice()),
            MimeType::Text,
        )
        .map_err(|error| format!("写入 Wayland 剪贴板失败：{error}"))
}

pub fn read_clipboard_text() -> Result<Option<String>, String> {
    #[cfg(target_os = "linux")]
    {
        let x11_result = read_arboard_clipboard_text();
        let wayland_result = std::env::var_os("WAYLAND_DISPLAY")
            .is_some()
            .then(read_wayland_clipboard_text);

        match (&x11_result, &wayland_result) {
            (Err(x11_error), Some(Err(wayland_error))) => {
                return Err(format!("{x11_error}；{wayland_error}"));
            }
            (Err(x11_error), None) => return Err(x11_error.clone()),
            _ => {}
        }

        let x11 = x11_result.unwrap_or(None);
        let wayland = wayland_result.and_then(Result::ok).flatten();
        let monitor = LINUX_CLIPBOARD_TEXT_MONITOR
            .get_or_init(|| Mutex::new(LinuxClipboardTextMonitor::default()));
        return monitor
            .lock()
            .map_err(|_| "剪贴板变化状态锁定失败".to_string())
            .map(|mut monitor| monitor.observe(x11, wayland));
    }

    #[cfg(not(target_os = "linux"))]
    read_arboard_clipboard_text()
}

pub fn write_clipboard_text(text: String) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("剪贴板文本为空".into());
    }

    #[cfg(target_os = "linux")]
    {
        let x11_result = write_arboard_clipboard_text(text.clone());
        let wayland_result = std::env::var_os("WAYLAND_DISPLAY")
            .is_some()
            .then(|| write_wayland_clipboard_text(text));
        return match (x11_result, wayland_result) {
            (Ok(()), _) | (_, Some(Ok(()))) => Ok(()),
            (Err(x11_error), Some(Err(wayland_error))) => {
                Err(format!("{x11_error}；{wayland_error}"))
            }
            (Err(x11_error), None) => Err(x11_error),
        };
    }

    #[cfg(not(target_os = "linux"))]
    write_arboard_clipboard_text(text)
}

fn encode_rgba_png(width: usize, height: usize, bytes: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Cursor;

    let width = u32::try_from(width).map_err(|_| "剪贴板图片宽度过大".to_string())?;
    let height = u32::try_from(height).map_err(|_| "剪贴板图片高度过大".to_string())?;
    let img = image::RgbaImage::from_raw(width, height, bytes.to_vec())
        .ok_or_else(|| "剪贴板图片像素数据不完整".to_string())?;
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|error| format!("编码剪贴板 PNG 失败：{error}"))?;
    Ok(out)
}

fn save_rgba_png(path: &Path, width: usize, height: usize, bytes: &[u8]) -> Result<(), String> {
    let png = encode_rgba_png(width, height, bytes)?;
    std::fs::write(path, png).map_err(|error| format!("保存剪贴板图片失败：{error}"))
}

fn image_mime_for_path(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

fn percent_decode_file_uri(line: &str) -> Option<PathBuf> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let raw_path = trimmed
        .strip_prefix("file://localhost")
        .or_else(|| trimmed.strip_prefix("file://"))?;
    let bytes = raw_path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            decoded.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let path_str = String::from_utf8(decoded).ok()?;
    Some(PathBuf::from(path_str))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn read_image_file_for_clipboard(path: &Path) -> Result<Option<ClipboardImageBytes>, String> {
    let Some(mime_type) = image_mime_for_path(path) else {
        return Ok(None);
    };
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() == 0 {
        return Ok(None);
    }
    if meta.len() as usize > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err("剪贴板图片超过 16 MB 上限".into());
    }
    let bytes = std::fs::read(path).map_err(|error| format!("读取剪贴板图片文件失败：{error}"))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("pasted-image.png")
        .to_string();
    Ok(Some(ClipboardImageBytes {
        bytes,
        mime_type: mime_type.to_string(),
        file_name,
    }))
}

fn read_arboard_clipboard_image_bytes() -> Result<Option<ClipboardImageBytes>, String> {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return Ok(None);
    };
    let Ok(image) = clipboard.get_image() else {
        return Ok(None);
    };
    let png = encode_rgba_png(image.width, image.height, image.bytes.as_ref())?;
    if png.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err("剪贴板图片超过 16 MB 上限".into());
    }
    let file_name = format!("pasted-image-{}.png", Local::now().format("%Y%m%d-%H%M%S"));
    Ok(Some(ClipboardImageBytes {
        bytes: png,
        mime_type: "image/png".to_string(),
        file_name,
    }))
}

#[cfg(target_os = "linux")]
enum WaylandClipboardImageOutcome {
    Image(ClipboardImageBytes),
    HasTextOnly,
    EmptyOrUnavailable,
}

#[cfg(target_os = "linux")]
fn read_wayland_clipboard_image_bytes() -> Result<WaylandClipboardImageOutcome, String> {
    use wl_clipboard_rs::paste::{
        ClipboardType, Error as WaylandClipboardError, MimeType, Seat, get_contents, get_mime_types,
    };

    let mime_types = match get_mime_types(ClipboardType::Regular, Seat::Unspecified) {
        Ok(types) => types,
        Err(
            WaylandClipboardError::ClipboardEmpty
            | WaylandClipboardError::NoMimeType
            | WaylandClipboardError::NoSeats,
        ) => return Ok(WaylandClipboardImageOutcome::EmptyOrUnavailable),
        Err(_) => return Ok(WaylandClipboardImageOutcome::EmptyOrUnavailable),
    };

    let image_mimes: &[(&str, &str)] = &[
        ("image/png", "png"),
        ("image/jpeg", "jpg"),
        ("image/webp", "webp"),
        ("image/gif", "gif"),
    ];
    for (mime, ext) in image_mimes {
        if !mime_types.contains(*mime) {
            continue;
        }
        let Ok((pipe, _)) =
            get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Specific(mime))
        else {
            continue;
        };
        let mut bytes = Vec::new();
        pipe.take((MAX_CLIPBOARD_IMAGE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("读取 Wayland 剪贴板图片失败：{error}"))?;
        if bytes.is_empty() {
            continue;
        }
        if bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
            return Err("剪贴板图片超过 16 MB 上限".into());
        }
        let file_name = format!(
            "pasted-image-{}.{ext}",
            Local::now().format("%Y%m%d-%H%M%S")
        );
        return Ok(WaylandClipboardImageOutcome::Image(ClipboardImageBytes {
            bytes,
            mime_type: (*mime).to_string(),
            file_name,
        }));
    }

    if mime_types.contains("text/uri-list")
        && let Ok((pipe, _)) = get_contents(
            ClipboardType::Regular,
            Seat::Unspecified,
            MimeType::Specific("text/uri-list"),
        )
    {
        let mut raw = String::new();
        if pipe.take(64 * 1024).read_to_string(&mut raw).is_ok() {
            for line in raw.lines() {
                if let Some(path) = percent_decode_file_uri(line)
                    && let Some(img) = read_image_file_for_clipboard(&path)?
                {
                    return Ok(WaylandClipboardImageOutcome::Image(img));
                }
            }
        }
    }

    let has_text = mime_types.iter().any(|m| {
        m.starts_with("text/plain")
            || m.eq_ignore_ascii_case("UTF8_STRING")
            || m.eq_ignore_ascii_case("STRING")
            || m.eq_ignore_ascii_case("TEXT")
    });
    if has_text {
        return Ok(WaylandClipboardImageOutcome::HasTextOnly);
    }
    Ok(WaylandClipboardImageOutcome::EmptyOrUnavailable)
}

pub fn read_clipboard_image_bytes() -> Result<Option<ClipboardImageBytes>, String> {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            match read_wayland_clipboard_image_bytes()? {
                WaylandClipboardImageOutcome::Image(img) => return Ok(Some(img)),
                WaylandClipboardImageOutcome::HasTextOnly => return Ok(None),
                WaylandClipboardImageOutcome::EmptyOrUnavailable => {}
            }
        }
        return read_arboard_clipboard_image_bytes();
    }

    #[cfg(not(target_os = "linux"))]
    read_arboard_clipboard_image_bytes()
}

#[cfg(target_os = "windows")]
fn windows_snipping_overlay_running() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    for image_name in ["ScreenClippingHost.exe", "SnippingTool.exe"] {
        let Ok(output) = Command::new("tasklist")
            .args(["/FI", &format!("IMAGENAME eq {image_name}"), "/NH", "/FO", "CSV"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout
            .lines()
            .any(|line| line.to_ascii_lowercase().contains(&image_name.to_ascii_lowercase()))
        {
            return true;
        }
    }
    false
}

#[cfg(target_os = "windows")]
fn spawn_windows_snipping_overlay() -> Result<bool, String> {
    // Prefer native `ms-screenclip:` URI (Win10 1809+ & Win11) which opens the instant
    // region-capture overlay directly without launching the full SnippingTool window or
    // hitting the Win11 System32\SnippingTool.exe UWP alias stub early-exit trap.
    if Command::new("explorer.exe")
        .arg("ms-screenclip:")
        .spawn()
        .is_ok()
    {
        return Ok(true);
    }

    let windows_dir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let snipping_tool = PathBuf::from(windows_dir)
        .join("System32")
        .join("SnippingTool.exe");
    Command::new(&snipping_tool)
        .arg("/clip")
        .spawn()
        .map_err(|error| format!("启动 Windows 截图工具失败：{error}"))?;
    Ok(false)
}

#[cfg(target_os = "windows")]
fn capture_windows_region(path: &Path) -> Result<Option<PathBuf>, String> {
    let previous = clipboard_image_fingerprint();
    let used_screenclip = spawn_windows_snipping_overlay()?;
    let started = std::time::Instant::now();
    let mut overlay_seen = false;
    let mut overlay_gone_since: Option<std::time::Instant> = None;
    let mut fallback_triggered = !used_screenclip;
    let mut last_proc_check = started - Duration::from_secs(1);

    // Wait up to 60s for the user to finish dragging a region or cancel with Esc.
    while started.elapsed() < Duration::from_secs(60) {
        if save_new_clipboard_image(path, previous)? {
            return Ok(Some(path.to_path_buf()));
        }

        if last_proc_check.elapsed() >= Duration::from_millis(350) {
            last_proc_check = std::time::Instant::now();
            let running = windows_snipping_overlay_running();
            if running {
                overlay_seen = true;
                overlay_gone_since = None;
            } else if overlay_seen {
                let gone_at = *overlay_gone_since.get_or_insert_with(std::time::Instant::now);
                // Grace period after overlay closes so clipboard write finishes cleanly.
                if gone_at.elapsed() >= Duration::from_millis(1200) {
                    return Ok(None);
                }
            } else if !fallback_triggered && started.elapsed() >= Duration::from_millis(2500) {
                // `ms-screenclip:` didn't bring up ScreenClippingHost (e.g. stripped LTSC);
                // fall back once to classic `SnippingTool.exe /clip`.
                fallback_triggered = true;
                let windows_dir =
                    std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
                let snipping_tool = PathBuf::from(windows_dir)
                    .join("System32")
                    .join("SnippingTool.exe");
                let _ = Command::new(&snipping_tool).arg("/clip").spawn();
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(None)
}

#[cfg(target_os = "windows")]
fn clipboard_image_fingerprint() -> Option<u64> {
    use std::{collections::hash_map::DefaultHasher, hash::Hash, hash::Hasher};

    for attempt in 0..3 {
        if let Ok(mut clipboard) = arboard::Clipboard::new()
            && let Ok(image) = clipboard.get_image()
        {
            let mut hasher = DefaultHasher::new();
            image.width.hash(&mut hasher);
            image.height.hash(&mut hasher);
            image.bytes.as_ref().hash(&mut hasher);
            return Some(hasher.finish());
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn save_new_clipboard_image(path: &Path, previous: Option<u64>) -> Result<bool, String> {
    use std::{collections::hash_map::DefaultHasher, hash::Hash, hash::Hasher};

    // Retry briefly when ScreenClippingHost holds the Win32 clipboard lock mid-write.
    let mut image_opt = None;
    for attempt in 0..3 {
        if let Ok(mut clipboard) = arboard::Clipboard::new()
            && let Ok(img) = clipboard.get_image()
        {
            image_opt = Some(img);
            break;
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    let Some(image) = image_opt else {
        return Ok(false);
    };
    let mut hasher = DefaultHasher::new();
    image.width.hash(&mut hasher);
    image.height.hash(&mut hasher);
    image.bytes.as_ref().hash(&mut hasher);
    if previous == Some(hasher.finish()) {
        return Ok(false);
    }
    let width = u32::try_from(image.width).map_err(|_| "截图宽度过大".to_string())?;
    let height = u32::try_from(image.height).map_err(|_| "截图高度过大".to_string())?;
    let image = RgbaImage::from_raw(width, height, image.bytes.into_owned())
        .ok_or_else(|| "截图像素数据不完整".to_string())?;
    image
        .save(path)
        .map_err(|error| format!("保存截图失败：{error}"))?;
    Ok(true)
}

#[cfg(target_os = "linux")]
fn capture_linux_region(path: &Path) -> Result<Option<PathBuf>, String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        match Command::new("slurp").arg("-d").output() {
            Ok(selection) if !selection.status.success() => return Ok(None),
            Ok(selection) => {
                let geometry = parse_slurp_geometry(&selection.stdout)?;
                let status = Command::new("grim")
                    .args(["-g", &geometry])
                    .arg(path)
                    .status()
                    .map_err(|error| {
                        if error.kind() == std::io::ErrorKind::NotFound {
                            "Niri 截图需要安装 grim".to_string()
                        } else {
                            format!("启动 grim 截图失败：{error}")
                        }
                    })?;
                if status.success() && nonempty_file(path) {
                    return Ok(Some(path.to_path_buf()));
                }
                return Err("grim 未生成有效截图".into());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("启动 slurp 选区失败：{error}")),
        }
    }

    let candidates: &[(&str, &[&str])] = &[
        ("gnome-screenshot", &["-a", "-f"]),
        ("spectacle", &["-r", "-b", "-n", "-o"]),
        ("import", &[]),
    ];
    for (program, args) in candidates {
        match Command::new(program).args(*args).arg(path).status() {
            Ok(status) if status.success() && nonempty_file(path) => {
                return Ok(Some(path.to_path_buf()));
            }
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("启动截图工具失败：{error}")),
        }
    }
    Err("未检测到可用的区域截图工具".into())
}

#[cfg(target_os = "linux")]
fn parse_slurp_geometry(output: &[u8]) -> Result<String, String> {
    let geometry = std::str::from_utf8(output)
        .map_err(|error| format!("解析 slurp 选区失败：{error}"))?
        .trim();
    if geometry.is_empty() {
        return Err("slurp 未返回有效选区".into());
    }
    Ok(geometry.to_string())
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn nonempty_file(path: &Path) -> bool {
    path.metadata().is_ok_and(|metadata| metadata.len() > 0)
}

fn truncate_notification_text(raw: &str, max_chars: usize) -> String {
    let normalized = raw
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = normalized.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars > 1 {
        let prefix: String = taken.chars().take(max_chars - 1).collect();
        format!("{prefix}…")
    } else {
        taken
    }
}

pub fn send_desktop_notification(title: &str, body: &str, critical: bool) -> Result<(), String> {
    let clean_title = truncate_notification_text(title, 120);
    let clean_body = truncate_notification_text(body, 300);
    let final_title = if clean_title.is_empty() {
        "Astmora".to_string()
    } else {
        clean_title
    };

    #[cfg(target_os = "linux")]
    {
        let urgency = if critical { "critical" } else { "normal" };
        match Command::new("notify-send")
            .args([
                "--app-name=Astmora",
                "--urgency",
                urgency,
                "--",
                &final_title,
                &clean_body,
            ])
            .status()
        {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("notify-send exited with status {status}")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err("notify-send unavailable".to_string())
            }
            Err(error) => Err(format!("failed to launch notify-send: {error}")),
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = critical;
        let escape = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            escape(&clean_body),
            escape(&final_title),
        );
        match Command::new("osascript").args(["-e", &script]).status() {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("osascript exited with status {status}")),
            Err(error) => Err(format!("failed to launch osascript: {error}")),
        }
    }

    #[cfg(target_os = "windows")]
    {
        let _ = critical;
        let ps_script = r#"
$ErrorActionPreference = 'Stop'
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$title = [System.Security.SecurityElement]::Escape($env:ASTMORA_NOTIFY_TITLE)
$body = [System.Security.SecurityElement]::Escape($env:ASTMORA_NOTIFY_BODY)
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml("<toast><visual><binding template='ToastText02'><text id='1'>$title</text><text id='2'>$body</text></binding></visual></toast>")
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('ai.astmora.desktop').Show($toast)
"#;
        match Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                ps_script,
            ])
            .env("ASTMORA_NOTIFY_TITLE", &final_title)
            .env("ASTMORA_NOTIFY_BODY", &clean_body)
            .status()
        {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("powershell toast exited with status {status}")),
            Err(error) => Err(format!("failed to launch powershell toast: {error}")),
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (final_title, clean_body, critical);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_nonempty_screenshot_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("shot.png");
        std::fs::write(&path, []).unwrap();
        assert!(!nonempty_file(&path));
        std::fs::write(&path, [1_u8]).unwrap();
        assert!(nonempty_file(&path));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn parses_niri_slurp_geometry() {
        assert_eq!(
            parse_slurp_geometry(b"-120,32 640x480\n").unwrap(),
            "-120,32 640x480"
        );
        assert!(parse_slurp_geometry(b"  \n").is_err());
        assert!(parse_slurp_geometry(&[0xff]).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_clipboard_monitor_emits_only_the_backend_that_changed() {
        let mut monitor = LinuxClipboardTextMonitor::default();

        assert_eq!(
            monitor.observe(Some("x11-old".into()), Some("wayland-old".into())),
            Some("wayland-old".into())
        );
        assert_eq!(
            monitor.observe(Some("x11-new".into()), Some("wayland-old".into())),
            Some("x11-new".into())
        );
        assert_eq!(
            monitor.observe(Some("x11-new".into()), Some("wayland-old".into())),
            Some("x11-new".into())
        );
        assert_eq!(
            monitor.observe(Some("shared".into()), Some("shared".into())),
            Some("shared".into())
        );
    }

    #[test]
    fn decodes_percent_encoded_file_uri() {
        let decoded = percent_decode_file_uri("file:///tmp/%E6%88%AA%E5%9B%BE%201.png\r").unwrap();
        assert_eq!(decoded, PathBuf::from("/tmp/截图 1.png"));
        assert!(percent_decode_file_uri("# comment").is_none());
        assert!(percent_decode_file_uri("https://example.com/a.png").is_none());
    }

    #[test]
    fn encodes_rgba_to_png_bytes() {
        let png = encode_rgba_png(2, 2, &[255; 16]).unwrap();
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    #[test]
    fn truncates_and_normalizes_notification_text() {
        assert_eq!(
            truncate_notification_text("  line 1\n\tline 2\r\n  line 3 ", 120),
            "line 1 line 2 line 3"
        );
        assert_eq!(truncate_notification_text("abcdefgh", 5), "abcd…");
    }
}
