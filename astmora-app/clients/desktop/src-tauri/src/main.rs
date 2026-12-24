#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(target_os = "linux")]
    {
        if std::env::args().any(|arg| arg == "--native-pet-helper") {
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
