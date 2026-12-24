use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager,
};

const TRAY_ID: &str = "astmora-tray";
const MENU_SHOW: &str = "tray-show";
const MENU_LIVE_HUD: &str = "tray-live-hud";
const MENU_PET: &str = "tray-pet";
const MENU_CHECK_UPDATE: &str = "tray-check-update";
const MENU_SETTINGS: &str = "tray-settings";
const MENU_QUIT: &str = "tray-quit";

#[derive(Default)]
pub struct TrayState {
    installed: AtomicBool,
}

impl TrayState {
    pub fn mark_installed(&self, value: bool) {
        self.installed.store(value, Ordering::SeqCst);
    }

    pub fn is_installed(&self) -> bool {
        self.installed.load(Ordering::SeqCst)
    }
}

pub fn is_installed(app: &AppHandle) -> bool {
    app.try_state::<TrayState>()
        .is_some_and(|state| state.is_installed())
}

pub fn show_main_window(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    });
}

pub fn toggle_main_window(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window("main") {
            let visible = window.is_visible().unwrap_or(false);
            let minimized = window.is_minimized().unwrap_or(false);
            let focused = window.is_focused().unwrap_or(false);
            if visible && !minimized && focused {
                let _ = window.hide();
            } else {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
    });
}

pub fn setup(app: &AppHandle) {
    let result: tauri::Result<()> = (|| {
        let show_item = MenuItem::with_id(app, MENU_SHOW, "显示主窗口", true, None::<&str>)?;
        let live_item = MenuItem::with_id(
            app,
            MENU_LIVE_HUD,
            "呼出 Astmora Live (Ctrl+Shift+Space)",
            true,
            None::<&str>,
        )?;
        let pet_item = MenuItem::with_id(
            app,
            MENU_PET,
            "显示 / 隐藏悬浮机器人",
            true,
            None::<&str>,
        )?;
        let update_item =
            MenuItem::with_id(app, MENU_CHECK_UPDATE, "检查更新", true, None::<&str>)?;
        let settings_item =
            MenuItem::with_id(app, MENU_SETTINGS, "打开设置", true, None::<&str>)?;
        let sep = PredefinedMenuItem::separator(app)?;
        let quit_item = MenuItem::with_id(app, MENU_QUIT, "退出 Astmora", true, None::<&str>)?;

        let menu = Menu::with_items(
            app,
            &[
                &show_item,
                &live_item,
                &pet_item,
                &update_item,
                &settings_item,
                &sep,
                &quit_item,
            ],
        )?;

        let mut builder = TrayIconBuilder::with_id(TRAY_ID)
            .menu(&menu)
            .tooltip("Astmora 工作台")
            .show_menu_on_left_click(false)
            .on_menu_event(|app, event| match event.id().as_ref() {
                MENU_SHOW => show_main_window(app),
                MENU_LIVE_HUD => crate::live_overlay::toggle_live_hud_sync(app),
                MENU_PET => crate::pet::toggle_pet_sync(app),
                MENU_CHECK_UPDATE => {
                    show_main_window(app);
                    let _ = app.emit("desktop://check-update-requested", ());
                }
                MENU_SETTINGS => {
                    show_main_window(app);
                    let _ = app.emit("desktop://open-settings-requested", ());
                }
                MENU_QUIT => {
                    app.exit(0);
                }
                _ => {}
            })
            .on_tray_icon_event(|tray, event| match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } => {
                    toggle_main_window(tray.app_handle());
                }
                TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => {
                    show_main_window(tray.app_handle());
                }
                _ => {}
            });

        if let Some(icon) = app.default_window_icon().cloned() {
            builder = builder.icon(icon);
        }

        let _tray = builder.build(app)?;
        Ok(())
    })();

    match result {
        Ok(()) => {
            if let Some(state) = app.try_state::<TrayState>() {
                state.mark_installed(true);
            }
        }
        Err(error) => {
            eprintln!("Astmora system tray initialization skipped: {error}");
            if let Some(state) = app.try_state::<TrayState>() {
                state.mark_installed(false);
            }
        }
    }
}

#[tauri::command]
pub fn desktop_quit_app(app: AppHandle, window: tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("仅主窗口可退出应用".into());
    }
    app.exit(0);
    Ok(())
}
