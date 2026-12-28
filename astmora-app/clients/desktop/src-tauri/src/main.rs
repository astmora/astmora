#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Some(res) = astmora_control::maybe_run_vdd_maintenance_from_env() {
        if let Err(err) = res {
            eprintln!("[vdd-maintenance] {err}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(res) = astmora_control::maybe_run_display_watchdog_from_env() {
        if let Err(err) = res {
            eprintln!("[display-watchdog] {err}");
            std::process::exit(1);
        }
        return;
    }

    #[cfg(target_os = "macos")]
    {
        let args: Vec<String> = std::env::args().collect();
        if args.iter().any(|a| a == "--internal-serve") {
            let quiet = args.iter().any(|a| a == "--quiet");
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("failed to build tokio runtime for embedded macOS server");
            let res = rt.block_on(astmora_server::run_server(astmora_server::ServerOptions {
                quiet_logs: quiet,
                ..Default::default()
            }));
            if let Err(err) = res {
                eprintln!("astmora embedded server error: {err}");
                std::process::exit(1);
            }
            return;
        }
    }

    #[cfg(target_os = "linux")]
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(pos) = args.iter().position(|a| a == "--native-screenshot-overlay") {
            let Some(out_path) = args.get(pos + 1) else {
                eprintln!("--native-screenshot-overlay requires an output PNG path");
                std::process::exit(2);
            };
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                // Ensure zwlr_layer_shell_v1 runs natively on Wayland even when main Tauri uses XWayland.
                // SAFETY: called at process start before any threads are spawned.
                unsafe {
                    std::env::set_var("GDK_BACKEND", "wayland");
                    std::env::remove_var("GDK_SCALE");
                    std::env::remove_var("GDK_DPI_SCALE");
                }
            }
            let code = astmora_desktop_tauri_lib::native_screenshot::run_overlay_cli(
                std::path::Path::new(out_path),
            );
            std::process::exit(code);
        }

        if args.iter().any(|a| a == "--screenshot" || a == "--screenshot-region") {
            std::process::exit(astmora_desktop_tauri_lib::run_cli_screenshot_trigger());
        }

        if args.iter().any(|arg| arg == "--native-pet-helper") {
            // The native robot pet uses `zwlr_layer_shell_v1` (gtk-layer-shell), which requires a
            // native Wayland GDK display even when the main Tauri workbench switches to XWayland
            // for crisp 1:1 physical rendering on niri fractional scaling.
            // SAFETY: called at process start before any threads are spawned.
            unsafe {
                std::env::set_var("GDK_BACKEND", "wayland");
                std::env::remove_var("GDK_SCALE");
                std::env::remove_var("GDK_DPI_SCALE");
            }
            astmora_desktop_tauri_lib::native_pet::run_wayland_helper();
            return;
        }

        if std::env::var_os("WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS").is_none() {
            // Work around WebKitGTK 2.54.x DisplayRefreshMonitor SIGFPE (0 / 0) when a Wayland
            // monitor hotplugs or transitions and briefly reports a 0 Hz refresh rate.
            // Setting 60 keeps 60 Hz & 144 Hz monitors at native FPS (144 % 60 != 0 -> unthrottled)
            // while ensuring the 0 Hz branch divides by 60 instead of 0.
            // SAFETY: called at process start before any threads are spawned.
            unsafe {
                std::env::set_var("WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS", "60");
            }
        }

        // SAFETY: called at process start before any threads are spawned.
        unsafe {
            astmora_desktop_tauri_lib::configure_linux_display_backend();
        }
    }
    astmora_desktop_tauri_lib::run()
}
