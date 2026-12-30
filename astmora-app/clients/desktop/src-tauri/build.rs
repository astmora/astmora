fn main() {
    println!("cargo:rerun-if-env-changed=ASTMORA_DESKTOP_VERSION_NAME");
    println!("cargo:rerun-if-env-changed=ASTMORA_DESKTOP_VERSION_CODE");
    println!("cargo:rerun-if-env-changed=ASTMORA_BUILD_RELEASES_URL");
    println!("cargo:rerun-if-env-changed=ASTMORA_RELEASES_CHANNEL");
    println!("cargo:rerun-if-env-changed=ASTMORA_RELEASES_APP_SLUG");
    let version_name = std::env::var("ASTMORA_DESKTOP_VERSION_NAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "1.0.20261229.2".to_string());
    let version_code = std::env::var("ASTMORA_DESKTOP_VERSION_CODE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| "2026122902".to_string());
    let releases_url = std::env::var("ASTMORA_BUILD_RELEASES_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://dl.astmora.ai".to_string());
    let releases_channel = match std::env::var("ASTMORA_RELEASES_CHANNEL")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "dev" | "develop" | "development" | "nightly" | "canary" => "dev".to_string(),
        _ => "stable".to_string(),
    };
    let releases_app_slug = std::env::var("ASTMORA_RELEASES_APP_SLUG")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if releases_channel == "dev" {
                "astmora-dev".to_string()
            } else {
                "astmora".to_string()
            }
        });
    println!("cargo:rustc-env=ASTMORA_DESKTOP_VERSION_NAME={version_name}");
    println!("cargo:rustc-env=ASTMORA_DESKTOP_VERSION_CODE={version_code}");
    println!("cargo:rustc-env=ASTMORA_BUILD_RELEASES_URL={releases_url}");
    println!("cargo:rustc-env=ASTMORA_BUILD_RELEASES_CHANNEL={releases_channel}");
    println!("cargo:rustc-env=ASTMORA_BUILD_RELEASES_APP_SLUG={releases_app_slug}");

    if std::env::var("PROFILE").as_deref() == Ok("release")
        && std::env::var_os("CARGO_FEATURE_CUSTOM_PROTOCOL").is_none()
    {
        panic!("release builds must enable the custom-protocol feature");
    }

    // Having an app ACL makes ungranted app commands deny-by-default.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "desktop_pet_control",
            "desktop_pet_sync_layout",
            "get_desktop_pet_state",
            "set_desktop_pet_enabled",
            "desktop_panel_browser",
            "list_local_desktop_apps",
            "launch_local_app",
            "open_external_url",
            "get_desktop_connection_state",
            "switch_desktop_connection_mode",
            "list_shared_hosts",
            "upsert_shared_host",
            "remove_shared_host",
            "set_active_shared_host",
            "get_desktop_web_access_state",
            "set_desktop_web_access",
            "list_desktop_web_sessions",
            "revoke_desktop_web_session",
            "revoke_all_desktop_web_sessions",
            "desktop_window_control",
            "open_remote_control_window",
            "resize_remote_control_window",
            "open_live_session",
            "toggle_live_hud",
            "set_live_hud_height",
            "trigger_live_voice",
            "close_live_session",
            "trigger_live_emergency_stop",
            "list_group_screen_displays",
            "start_group_screen_share",
            "stop_group_screen_share",
            "request_group_screen_keyframe",
            "read_clipboard_text",
            "write_clipboard_text",
            "desktop_notify",
            "desktop_focus_main_window",
            "desktop_capture_screenshot_region",
            "desktop_read_clipboard_image",
            "desktop_quit_app",
            "get_desktop_app_version",
            "set_desktop_update_channel",
            "check_for_update",
            "install_update",
        ]),
    ))
    .expect("build desktop permission manifest");
}
