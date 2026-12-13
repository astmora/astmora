use serde::Deserialize;
use tauri::{
    AppHandle, LogicalPosition, Manager, PhysicalPosition, PhysicalSize, Url, Webview, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, Window, menu::MenuBuilder,
};

const PET_PAGE: &str = "pet.html";
const CHAT_PAGE: &str = "pet-chat.html";
const WIDTH: f64 = 210.0;
const HEIGHT: f64 = 224.0;

pub fn should_autostart() -> bool {
    matches!(
        std::env::var("ASTMORA_SHOW_PET").as_deref(),
        Ok("1" | "true")
    )
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PetAction {
    Show,
    Hide,
    OpenWorkbench,
    OpenChat,
    CloseChat,
    Menu,
    Drag,
    Quit,
}

fn is_trusted_pet_origin(url: &Url) -> bool {
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or("");
    if (scheme == "tauri" && matches!(host, "localhost" | "tauri.localhost") && url.port().is_none())
        || (matches!(scheme, "http" | "https") && host == "tauri.localhost" && url.port().is_none())
    {
        return true;
    }
    scheme == "http" && host == "localhost" && url.port() == Some(3000)
}

fn is_trusted_main_live_origin(url: &Url) -> bool {
    url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
        && url.port().is_some()
}

fn trusted_page(label: &str, url: &Url) -> bool {
    let origin_ok = is_trusted_pet_origin(url) || (label == "main" && is_trusted_main_live_origin(url));
    origin_ok
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && match label {
            "main" => matches!(url.path(), "/" | "/index.html"),
            "pet" => url.path() == "/pet.html",
            "pet-chat" => url.path() == "/pet-chat.html",
            _ => false,
        }
}

fn check_caller(label: &str, url: &Url, action: PetAction) -> Result<(), String> {
    let allowed = match label {
        "main" => action == PetAction::Show,
        "pet" => action != PetAction::CloseChat,
        "pet-chat" => matches!(
            action,
            PetAction::CloseChat | PetAction::OpenWorkbench | PetAction::Drag
        ),
        _ => false,
    };
    if !trusted_page(label, url) || !allowed {
        return Err("桌宠命令来源或动作不匹配".into());
    }
    Ok(())
}

// Physical coordinates support scaled displays and monitors left of the primary.
fn clamped_position(
    desired: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    origin: PhysicalPosition<i32>,
    area: PhysicalSize<u32>,
) -> PhysicalPosition<i32> {
    let right = origin
        .x
        .saturating_add(area.width.saturating_sub(size.width) as i32);
    let bottom = origin
        .y
        .saturating_add(area.height.saturating_sub(size.height) as i32);
    PhysicalPosition::new(
        desired.x.clamp(origin.x, right),
        desired.y.clamp(origin.y, bottom),
    )
}

pub fn create(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    if let Some(window) = app.get_webview_window("pet") {
        return Ok(window);
    }
    let window =
        WebviewWindowBuilder::new(app, "pet", WebviewUrl::App(PET_PAGE.into()))
            .title("小牛 · Astmora 桌宠")
            .inner_size(WIDTH, HEIGHT)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .resizable(false)
            .maximizable(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .visible(false)
            .focused(false)
            .on_navigation(|url| trusted_page("pet", url))
            .on_menu_event(|window, event| {
                if let Err(error) = menu_action(window.app_handle(), event.id().as_ref()) {
                    eprintln!("desktop pet menu: {error}");
                }
            })
            .build()?;
    if let Some(monitor) = window.current_monitor()?.or(window.primary_monitor()?) {
        let area = monitor.work_area();
        let size = tauri::LogicalSize::new(WIDTH, HEIGHT).to_physical(monitor.scale_factor());
        let desired = PhysicalPosition::new(
            area.position.x + area.size.width as i32 - size.width as i32 - 24,
            area.position.y + area.size.height as i32 - size.height as i32 - 24,
        );
        window.set_position(clamped_position(desired, size, area.position, area.size))?;
    }
    window.show()?;
    Ok(window)
}

fn open_workbench(app: &AppHandle) -> tauri::Result<()> {
    // A panel site view shares this window, so it is no longer only a WebviewWindow.
    if let Some(main) = app.get_window("main") {
        main.show()?;
        main.unminimize()?;
        main.set_focus()?;
    }
    Ok(())
}

fn open_chat(app: &AppHandle) -> tauri::Result<()> {
    let chat = if let Some(chat) = app.get_webview_window("pet-chat") {
        chat
    } else {
        WebviewWindowBuilder::new(
            app,
            "pet-chat",
            WebviewUrl::App(CHAT_PAGE.into()),
        )
        .title("和小牛聊聊 · Astmora")
        .inner_size(340.0, 300.0)
        .resizable(false)
        .maximizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .focused(false)
        .on_navigation(|url| trusted_page("pet-chat", url))
        .build()?
    };
    if let Some(pet) = app.get_webview_window("pet") {
        if let Some(monitor) = pet.current_monitor()? {
            let area = monitor.work_area();
            let position = pet.outer_position()?;
            let pet_size = pet.outer_size()?;
            let size = chat.outer_size()?;
            let desired = PhysicalPosition::new(
                position.x + (pet_size.width / 2) as i32 - size.width as i32
                    + (72.0 * monitor.scale_factor()) as i32,
                position.y - size.height as i32 + (65.0 * monitor.scale_factor()) as i32,
            );
            chat.set_position(clamped_position(desired, size, area.position, area.size))?;
        }
    }
    chat.show()?;
    chat.unminimize()?;
    chat.set_focus()?;
    #[cfg(target_os = "linux")]
    crate::pet_niri::align_after_show(chat);
    Ok(())
}

fn menu_action(app: &AppHandle, id: &str) -> tauri::Result<()> {
    match id {
        "pet:chat" => open_chat(app)?,
        "pet:workbench" => open_workbench(app)?,
        "pet:hide" => hide_pet(app)?,
        "pet:quit" => app.exit(0),
        "pet:pet" | "pet:feed" | "pet:sleep" => {
            if let Some(pet) = app.get_webview_window("pet") {
                // Only the enum-like IDs above reach this script; no external JS input.
                let reaction = id.strip_prefix("pet:").unwrap();
                pet.eval(format!("window.dispatchEvent(new CustomEvent('pet-reaction', {{ detail: '{reaction}' }}))"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn popup_menu(pet: &Window) -> tauri::Result<()> {
    let menu = MenuBuilder::new(pet)
        .text("pet:chat", "和小牛聊天")
        .separator()
        .text("pet:pet", "摸摸头")
        .text("pet:feed", "喂草")
        .text("pet:sleep", "睡觉 / 叫醒")
        .separator()
        .text("pet:workbench", "打开工作台")
        .text("pet:hide", "收起小牛（回工作台）")
        .text("pet:quit", "退出桌面端")
        .build()?;
    pet.popup_menu_at(&menu, LogicalPosition::new(30.0, 40.0))
}

fn hide_pet(app: &AppHandle) -> tauri::Result<()> {
    open_workbench(app)?;
    if let Some(chat) = app.get_webview_window("pet-chat") {
        chat.hide()?;
    }
    if let Some(pet) = app.get_webview_window("pet") {
        pet.hide()?;
    }
    Ok(())
}

#[tauri::command]
pub async fn desktop_pet_control(
    app: AppHandle,
    webview: Webview,
    action: PetAction,
) -> Result<(), String> {
    check_caller(
        webview.label(),
        &webview.url().map_err(|e| e.to_string())?,
        action,
    )?;
    control(&app, &webview, action).map_err(|e| e.to_string())
}

fn control(app: &AppHandle, caller: &Webview, action: PetAction) -> tauri::Result<()> {
    // The caller may be the main webview after a panel site view is attached.
    let window = caller.window();
    match action {
        PetAction::Show => {
            let pet = create(app)?;
            pet.show()?;
            pet.unminimize()?;
            pet.set_focus()?;
        }
        PetAction::OpenWorkbench => open_workbench(app)?,
        PetAction::OpenChat => open_chat(app)?,
        PetAction::CloseChat => window.hide()?,
        PetAction::Drag => {
            if caller.label() == "pet" {
                if let Some(chat) = app.get_webview_window("pet-chat") {
                    chat.hide()?;
                }
            }
            window.start_dragging()?;
        }
        PetAction::Menu => popup_menu(&window)?,
        PetAction::Hide => hide_pet(app)?,
        PetAction::Quit => app.exit(0),
    }
    Ok(())
}

pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        let app = window.app_handle();
        if window.label() == "main" {
            let tray_active = crate::tray::is_installed(app);
            let pet_visible = app
                .get_webview_window("pet")
                .is_some_and(|pet| pet.is_visible().unwrap_or(false));
            if tray_active || pet_visible {
                api.prevent_close();
                let _ = window.hide();
            } else {
                // A hidden pet is still a live window and otherwise keeps the
                // process resident after main is destroyed, with no recovery UI.
                app.exit(0);
            }
        } else if window.label() == "pet-chat" {
            // Keep draft, transcript and any active stream alive when dismissed.
            api.prevent_close();
            let _ = window.hide();
        } else if window.label() == "pet" {
            api.prevent_close();
            let _ = hide_pet(app);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_expected_pages_and_actions_can_control_the_pet() {
        for url in [
            "http://localhost:3000/",
            "http://localhost:3000/#/chat",
            "http://localhost:3000/index.html",
            "tauri://localhost/",
            "tauri://localhost/index.html",
            "http://tauri.localhost/",
            "https://tauri.localhost/index.html",
        ] {
            assert!(check_caller("main", &url.parse().unwrap(), PetAction::Show).is_ok());
            assert!(check_caller("main", &url.parse().unwrap(), PetAction::Quit).is_err());
        }
        assert!(
            check_caller(
                "pet",
                &"http://localhost:3000/pet.html".parse().unwrap(),
                PetAction::OpenChat
            )
            .is_ok()
        );
        assert!(
            check_caller(
                "pet",
                &"tauri://localhost/pet.html".parse().unwrap(),
                PetAction::OpenChat
            )
            .is_ok()
        );
        assert!(
            check_caller(
                "pet-chat",
                &"http://tauri.localhost/pet-chat.html".parse().unwrap(),
                PetAction::CloseChat
            )
            .is_ok()
        );
        assert!(
            check_caller(
                "pet-chat",
                &"http://localhost:3000/pet-chat.html".parse().unwrap(),
                PetAction::Quit
            )
            .is_err()
        );
        assert!(
            check_caller(
                "pet",
                &"http://localhost:3000/pet-chat.html".parse().unwrap(),
                PetAction::Menu
            )
            .is_err()
        );
        for url in [
            "https://localhost:3000/pet.html",
            "http://127.0.0.1:3000/pet.html",
            "http://localhost:3001/pet.html",
            "http://localhost:3000/files/evil.html",
            "http://localhost:3000/pet.html?redirect=x",
            "http://user@localhost:3000/pet.html",
        ] {
            assert!(check_caller("pet", &url.parse().unwrap(), PetAction::Quit).is_err());
        }
        assert!(!trusted_page(
            "other",
            &"http://localhost:3000/pet.html".parse().unwrap()
        ));
        assert!(!trusted_page(
            "pet",
            &"http://localhost:3000/".parse().unwrap()
        ));
        assert!(serde_json::from_str::<PetAction>("\"launch_process\"").is_err());
    }

    #[test]
    fn placement_clamps_to_negative_monitor_work_area() {
        assert_eq!(
            clamped_position(
                PhysicalPosition::new(-100, 900),
                PhysicalSize::new(340, 660),
                PhysicalPosition::new(-1920, 30),
                PhysicalSize::new(1920, 1050)
            ),
            PhysicalPosition::new(-340, 420),
        );
        assert_eq!(
            clamped_position(
                PhysicalPosition::new(-2000, -500),
                PhysicalSize::new(340, 660),
                PhysicalPosition::new(-1920, 30),
                PhysicalSize::new(1920, 1050)
            ),
            PhysicalPosition::new(-1920, 30),
        );
    }

    #[test]
    fn undersized_monitor_does_not_panic() {
        assert_eq!(
            clamped_position(
                PhysicalPosition::new(0, 0),
                PhysicalSize::new(680, 1320),
                PhysicalPosition::new(20, 40),
                PhysicalSize::new(600, 800)
            ),
            PhysicalPosition::new(20, 40)
        );
    }
}
