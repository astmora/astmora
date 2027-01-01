use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use std::{io::Read, process::Command};

use chrono::Local;

use crate::platform::{ClipboardImageBytes, MAX_CLIPBOARD_IMAGE_BYTES, encode_rgba_png};

#[cfg(target_os = "linux")]
const SUPPORTED_IMAGE_MIMES: &[(&str, &str, &str)] = &[
    ("image/png", "image/png", "png"),
    ("image/x-png", "image/png", "png"),
    ("image/jpeg", "image/jpeg", "jpg"),
    ("image/jpg", "image/jpeg", "jpg"),
    ("image/webp", "image/webp", "webp"),
    ("image/gif", "image/gif", "gif"),
    ("image/bmp", "image/bmp", "bmp"),
    ("image/x-bmp", "image/bmp", "bmp"),
];

pub(crate) fn image_mime_for_path(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "bmp" => Some("image/bmp"),
        "svg" => Some("image/svg+xml"),
        "avif" => Some("image/avif"),
        "heic" => Some("image/heic"),
        "heif" => Some("image/heif"),
        "tif" | "tiff" => Some("image/tiff"),
        _ => None,
    }
}

pub(crate) fn percent_decode_file_uri(line: &str) -> Option<PathBuf> {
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

/// Extracts local filesystem paths from either `text/uri-list` or
/// `x-special/gnome-copied-files` (whose first line is `copy` or `cut`).
pub(crate) fn extract_file_uri_paths(raw: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.eq_ignore_ascii_case("copy")
            || trimmed.eq_ignore_ascii_case("cut")
        {
            continue;
        }
        if let Some(path) = percent_decode_file_uri(trimmed) {
            out.push(path);
        }
    }
    out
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

fn read_first_image_from_paths(paths: &[PathBuf]) -> Result<Option<ClipboardImageBytes>, String> {
    for path in paths {
        if let Some(img) = read_image_file_for_clipboard(path)? {
            return Ok(Some(img));
        }
    }
    Ok(None)
}

fn read_arboard_clipboard_image_bytes() -> Result<Option<ClipboardImageBytes>, String> {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return Ok(None);
    };
    if let Ok(image) = clipboard.get_image() {
        let png = encode_rgba_png(image.width, image.height, image.bytes.as_ref())?;
        if png.len() > MAX_CLIPBOARD_IMAGE_BYTES {
            return Err("剪贴板图片超过 16 MB 上限".into());
        }
        let file_name = format!("pasted-image-{}.png", Local::now().format("%Y%m%d-%H%M%S"));
        return Ok(Some(ClipboardImageBytes {
            bytes: png,
            mime_type: "image/png".to_string(),
            file_name,
        }));
    }
    if let Ok(files) = clipboard.get().file_list() {
        return read_first_image_from_paths(&files);
    }
    Ok(None)
}

#[cfg(target_os = "linux")]
enum WaylandClipboardImageOutcome {
    Image(ClipboardImageBytes),
    HasTextOnly,
    EmptyOrUnavailable,
}

#[cfg(target_os = "linux")]
fn is_plain_text_mime(mime: &str) -> bool {
    mime.starts_with("text/plain")
        || mime.eq_ignore_ascii_case("UTF8_STRING")
        || mime.eq_ignore_ascii_case("STRING")
        || mime.eq_ignore_ascii_case("TEXT")
}

#[cfg(target_os = "linux")]
fn pick_supported_image_mime<'a, I>(offered: I) -> Option<(&'static str, &'static str, &'static str)>
where
    I: IntoIterator<Item = &'a str>,
{
    let set: std::collections::HashSet<&str> = offered.into_iter().collect();
    SUPPORTED_IMAGE_MIMES
        .iter()
        .copied()
        .find(|(offer, _, _)| set.contains(offer))
}

#[cfg(target_os = "linux")]
fn build_named_clipboard_image(
    bytes: Vec<u8>,
    canonical_mime: &str,
    ext: &str,
) -> Result<Option<ClipboardImageBytes>, String> {
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err("剪贴板图片超过 16 MB 上限".into());
    }
    let file_name = format!("pasted-image-{}.{ext}", Local::now().format("%Y%m%d-%H%M%S"));
    Ok(Some(ClipboardImageBytes {
        bytes,
        mime_type: canonical_mime.to_string(),
        file_name,
    }))
}

#[cfg(target_os = "linux")]
fn read_wayland_clipboard_via_cli() -> Result<WaylandClipboardImageOutcome, String> {
    let Ok(list_out) = Command::new("wl-paste").arg("--list-types").output() else {
        return Ok(WaylandClipboardImageOutcome::EmptyOrUnavailable);
    };
    if !list_out.status.success() {
        return Ok(WaylandClipboardImageOutcome::EmptyOrUnavailable);
    }
    let list_str = String::from_utf8_lossy(&list_out.stdout);
    let types: Vec<&str> = list_str
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if types.is_empty() {
        return Ok(WaylandClipboardImageOutcome::EmptyOrUnavailable);
    }

    if let Some((offer_mime, canonical_mime, ext)) = pick_supported_image_mime(types.iter().copied())
        && let Ok(out) = Command::new("wl-paste")
            .args(["--no-newline", "--type", offer_mime])
            .output()
        && out.status.success()
        && let Some(img) = build_named_clipboard_image(out.stdout, canonical_mime, ext)?
    {
        return Ok(WaylandClipboardImageOutcome::Image(img));
    }

    for uri_mime in ["text/uri-list", "x-special/gnome-copied-files"] {
        if !types.contains(&uri_mime) {
            continue;
        }
        if let Ok(out) = Command::new("wl-paste")
            .args(["--no-newline", "--type", uri_mime])
            .output()
            && out.status.success()
        {
            let paths = extract_file_uri_paths(&String::from_utf8_lossy(&out.stdout));
            if let Some(img) = read_first_image_from_paths(&paths)? {
                return Ok(WaylandClipboardImageOutcome::Image(img));
            }
        }
    }

    if types.iter().any(|m| is_plain_text_mime(m)) {
        return Ok(WaylandClipboardImageOutcome::HasTextOnly);
    }
    Ok(WaylandClipboardImageOutcome::EmptyOrUnavailable)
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
        )
        | Err(_) => return read_wayland_clipboard_via_cli(),
    };

    for (offer_mime, canonical_mime, ext) in SUPPORTED_IMAGE_MIMES {
        if !mime_types.contains(*offer_mime) {
            continue;
        }
        let Ok((pipe, _)) =
            get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Specific(offer_mime))
        else {
            continue;
        };
        let mut bytes = Vec::new();
        pipe.take((MAX_CLIPBOARD_IMAGE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("读取 Wayland 剪贴板图片失败：{error}"))?;
        if let Some(img) = build_named_clipboard_image(bytes, canonical_mime, ext)? {
            return Ok(WaylandClipboardImageOutcome::Image(img));
        }
    }

    for uri_mime in ["text/uri-list", "x-special/gnome-copied-files"] {
        if !mime_types.contains(uri_mime) {
            continue;
        }
        if let Ok((pipe, _)) =
            get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Specific(uri_mime))
        {
            let mut raw = String::new();
            if pipe.take(64 * 1024).read_to_string(&mut raw).is_ok() {
                let paths = extract_file_uri_paths(&raw);
                if let Some(img) = read_first_image_from_paths(&paths)? {
                    return Ok(WaylandClipboardImageOutcome::Image(img));
                }
            }
        }
    }

    if mime_types.iter().any(|m| is_plain_text_mime(m)) {
        return Ok(WaylandClipboardImageOutcome::HasTextOnly);
    }
    read_wayland_clipboard_via_cli()
}

#[cfg(target_os = "linux")]
fn read_linux_xclip_clipboard_image_bytes() -> Result<Option<ClipboardImageBytes>, String> {
    let Ok(targets_out) = Command::new("xclip")
        .args(["-selection", "clipboard", "-o", "-t", "TARGETS"])
        .output()
    else {
        return Ok(None);
    };
    if !targets_out.status.success() {
        return Ok(None);
    }
    let targets_str = String::from_utf8_lossy(&targets_out.stdout);
    let targets: Vec<&str> = targets_str
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if targets.is_empty() {
        return Ok(None);
    }

    if let Some((offer_mime, canonical_mime, ext)) =
        pick_supported_image_mime(targets.iter().copied())
        && let Ok(out) = Command::new("xclip")
            .args(["-selection", "clipboard", "-o", "-t", offer_mime])
            .output()
        && out.status.success()
        && let Some(img) = build_named_clipboard_image(out.stdout, canonical_mime, ext)?
    {
        return Ok(Some(img));
    }

    for uri_mime in ["text/uri-list", "x-special/gnome-copied-files"] {
        if !targets.contains(&uri_mime) {
            continue;
        }
        if let Ok(out) = Command::new("xclip")
            .args(["-selection", "clipboard", "-o", "-t", uri_mime])
            .output()
            && out.status.success()
        {
            let paths = extract_file_uri_paths(&String::from_utf8_lossy(&out.stdout));
            if let Some(img) = read_first_image_from_paths(&paths)? {
                return Ok(Some(img));
            }
        }
    }
    Ok(None)
}

pub fn read_clipboard_image_bytes() -> Result<Option<ClipboardImageBytes>, String> {
    #[cfg(target_os = "linux")]
    {
        let gdk_x11 = std::env::var("GDK_BACKEND").is_ok_and(|v| v.eq_ignore_ascii_case("x11"));
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            match read_wayland_clipboard_image_bytes()? {
                WaylandClipboardImageOutcome::Image(img) => return Ok(Some(img)),
                WaylandClipboardImageOutcome::HasTextOnly if !gdk_x11 => return Ok(None),
                WaylandClipboardImageOutcome::HasTextOnly
                | WaylandClipboardImageOutcome::EmptyOrUnavailable => {}
            }
        }
        if let Some(img) = read_arboard_clipboard_image_bytes()? {
            return Ok(Some(img));
        }
        if std::env::var_os("DISPLAY").is_some() {
            return read_linux_xclip_clipboard_image_bytes();
        }
        Ok(None)
    }

    #[cfg(not(target_os = "linux"))]
    read_arboard_clipboard_image_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_percent_encoded_file_uri() {
        let decoded = percent_decode_file_uri("file:///tmp/%E6%88%AA%E5%9B%BE%201.png\r").unwrap();
        assert_eq!(decoded, PathBuf::from("/tmp/截图 1.png"));
        assert!(percent_decode_file_uri("# comment").is_none());
        assert!(percent_decode_file_uri("https://example.com/a.png").is_none());
    }

    #[test]
    fn extracts_paths_from_gnome_copied_files_and_uri_list() {
        let gnome = "copy\nfile:///tmp/shot%201.png\nfile:///tmp/shot2.webp\n";
        assert_eq!(
            extract_file_uri_paths(gnome),
            vec![PathBuf::from("/tmp/shot 1.png"), PathBuf::from("/tmp/shot2.webp")]
        );
        let uri_list = "# Nautilus\nfile://localhost/tmp/a.bmp\n";
        assert_eq!(extract_file_uri_paths(uri_list), vec![PathBuf::from("/tmp/a.bmp")]);
    }

    #[test]
    fn maps_extended_image_extensions_and_reads_file() {
        assert_eq!(image_mime_for_path(Path::new("a.png")), Some("image/png"));
        assert_eq!(image_mime_for_path(Path::new("a.BMP")), Some("image/bmp"));
        assert_eq!(image_mime_for_path(Path::new("a.svg")), Some("image/svg+xml"));
        assert_eq!(image_mime_for_path(Path::new("a.txt")), None);

        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("demo.png");
        let png = encode_rgba_png(2, 2, &[255; 16]).unwrap();
        std::fs::write(&img_path, &png).unwrap();
        let loaded = read_image_file_for_clipboard(&img_path).unwrap().unwrap();
        assert_eq!(loaded.mime_type, "image/png");
        assert_eq!(loaded.file_name, "demo.png");
        assert_eq!(loaded.bytes, png);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn prefers_standard_and_alias_image_mimes() {
        assert_eq!(
            pick_supported_image_mime(["text/plain", "image/x-png"]),
            Some(("image/x-png", "image/png", "png"))
        );
        assert_eq!(
            pick_supported_image_mime(["image/bmp", "image/png"]),
            Some(("image/png", "image/png", "png"))
        );
        assert_eq!(pick_supported_image_mime(["text/plain", "UTF8_STRING"]), None);
    }
}
