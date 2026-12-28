//! Cross-platform wrapper for Windows native hidden-desktop isolation (`ISO-WIN` / `AstmoraIsolated`).
//!
//! Mirrors [`crate::isolated_x11`] so desktop actions, streaming, and AI agent tools can target
//! `ISO-WIN` uniformly on Windows without installing any virtual display driver, while compiling
//! cleanly as no-op/unsupported stubs on Linux and macOS.

use serde_json::Value;

pub const ISOLATED_WIN_DISPLAY_NAME: &str = "ISO-WIN";

pub fn is_supported() -> bool {
    cfg!(all(feature = "desktop-host", windows))
}

pub fn is_isolated_win_alias(raw: Option<&str>) -> bool {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = s.to_ascii_lowercase();
    lower == "iso-win"
        || lower == "astmoraisolated"
        || lower == "@isolated"
        || lower == "isolated"
        || lower == "隔离屏"
}

pub fn is_active() -> bool {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        winmedia::isolated_desktop::is_active()
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        false
    }
}

pub fn dimensions() -> (u32, u32) {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        winmedia::isolated_desktop::dimensions()
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        (1280, 720)
    }
}

pub fn ensure_started(
    width: Option<u16>,
    height: Option<u16>,
) -> Result<(String, u32, u32), String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        winmedia::isolated_desktop::ensure_started(width, height).map_err(|e| format!("{e:#}"))
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = (width, height);
        Err("Windows isolated desktop (ISO-WIN) is only supported on Windows".to_owned())
    }
}

pub async fn capture_jpeg(
    max_long_edge: u32,
    quality: u8,
) -> Result<(Vec<u8>, u32, u32, u32, u32), String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let shot = tokio::task::spawn_blocking(move || {
            winmedia::isolated_desktop::capture_jpeg(max_long_edge, quality)
        })
        .await
        .map_err(|e| format!("Windows 隔离桌面截屏任务异常: {e}"))?
        .map_err(|e| format!("{e:#}"))?;
        Ok((
            shot.jpeg_bytes,
            shot.width,
            shot.height,
            shot.screen_width,
            shot.screen_height,
        ))
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = (max_long_edge, quality);
        Err("Windows isolated desktop capture is only supported on Windows".to_owned())
    }
}

pub async fn dispatch_input(params: &Value) -> Result<Value, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let owned = params.clone();
        tokio::task::spawn_blocking(move || winmedia::isolated_desktop::dispatch_input(&owned))
            .await
            .map_err(|e| format!("Windows 隔离桌面输入任务异常: {e}"))?
            .map_err(|e| format!("{e:#}"))
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = params;
        Err("Windows isolated desktop input is only supported on Windows".to_owned())
    }
}

pub async fn spawn_url_in_isolated(url: &str) -> Result<u32, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let owned = url.to_owned();
        tokio::task::spawn_blocking(move || winmedia::isolated_desktop::spawn_url_in_isolated(&owned))
            .await
            .map_err(|e| format!("Windows 隔离桌面打开网址任务异常: {e}"))?
            .map_err(|e| format!("{e:#}"))
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = url;
        Err("Windows isolated desktop URL launch is only supported on Windows".to_owned())
    }
}

pub async fn spawn_app_in_isolated(app: &str, aliases: &[String]) -> Result<(String, u32), String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let app_owned = app.to_owned();
        let aliases_owned = aliases.to_vec();
        tokio::task::spawn_blocking(move || {
            winmedia::isolated_desktop::spawn_app_in_isolated(&app_owned, &aliases_owned)
        })
        .await
        .map_err(|e| format!("Windows 隔离桌面启动应用任务异常: {e}"))?
        .map_err(|e| format!("{e:#}"))
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = (app, aliases);
        Err("Windows isolated desktop app launch is only supported on Windows".to_owned())
    }
}

pub fn spawn_process_in_isolated(exe: &std::path::Path, args: &[String]) -> Result<u32, String> {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        winmedia::isolated_desktop::spawn_process_in_isolated(exe, args)
            .map_err(|e| format!("{e:#}"))
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = (exe, args);
        Err("Windows isolated desktop process launch is only supported on Windows".to_owned())
    }
}

pub async fn snapshot_windows() -> Value {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        tokio::task::spawn_blocking(winmedia::isolated_desktop::snapshot_windows)
            .await
            .unwrap_or_else(|_| {
                serde_json::json!({
                    "ok": true,
                    "backend": "isolated_win",
                    "display": ISOLATED_WIN_DISPLAY_NAME,
                    "focused": Value::Null,
                    "windows": [],
                    "controls": [],
                })
            })
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        serde_json::json!({
            "ok": true,
            "backend": "isolated_win",
            "display": ISOLATED_WIN_DISPLAY_NAME,
            "focused": Value::Null,
            "windows": [],
            "controls": [],
        })
    }
}

pub async fn focus_window_by_app(app_hint: &str) -> bool {
    #[cfg(all(feature = "desktop-host", windows))]
    {
        let owned = app_hint.to_owned();
        tokio::task::spawn_blocking(move || {
            winmedia::isolated_desktop::focus_window_by_app(&owned)
        })
        .await
        .unwrap_or(false)
    }
    #[cfg(not(all(feature = "desktop-host", windows)))]
    {
        let _ = app_hint;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_iso_win_aliases() {
        assert!(is_isolated_win_alias(Some("ISO-WIN")));
        assert!(is_isolated_win_alias(Some("iso-win")));
        assert!(is_isolated_win_alias(Some("@isolated")));
        assert!(is_isolated_win_alias(Some("隔离屏")));
        assert!(!is_isolated_win_alias(Some("main")));
        assert!(!is_isolated_win_alias(Some("auto")));
        assert!(!is_isolated_win_alias(None));
    }
}
