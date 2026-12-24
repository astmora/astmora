use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};

struct DesktopShortcuts {
    manager: GlobalHotKeyManager,
    registered: Vec<HotKey>,
    running: Arc<AtomicBool>,
}

thread_local! {
    static DESKTOP_SHORTCUTS: RefCell<Option<DesktopShortcuts>> = const { RefCell::new(None) };
}

#[allow(dead_code)]
pub fn install_screenshot_shortcut<F>(on_trigger: F) -> Result<(), String>
where
    F: FnMut() + Send + 'static,
{
    install_desktop_shortcuts(on_trigger, || {})
}

pub fn install_desktop_shortcuts<F1, F2>(on_screenshot: F1, on_live_toggle: F2) -> Result<(), String>
where
    F1: FnMut() + Send + 'static,
    F2: FnMut() + Send + 'static,
{
    let shortcuts = DesktopShortcuts::register(on_screenshot, on_live_toggle)?;
    DESKTOP_SHORTCUTS.with(|slot| {
        *slot.borrow_mut() = Some(shortcuts);
    });
    Ok(())
}

impl DesktopShortcuts {
    pub fn register<F1, F2>(mut on_screenshot: F1, mut on_live_toggle: F2) -> Result<Self, String>
    where
        F1: FnMut() + Send + 'static,
        F2: FnMut() + Send + 'static,
    {
        let manager =
            GlobalHotKeyManager::new().map_err(|error| format!("创建快捷键管理器失败：{error}"))?;
        let shot_hk = screenshot_hotkey();
        manager
            .register(shot_hk)
            .map_err(|error| format!("注册截图快捷键失败：{error}"))?;
        let mut registered = vec![shot_hk];

        let live_hk = live_hud_hotkey();
        let live_id = match manager.register(live_hk) {
            Ok(()) => {
                registered.push(live_hk);
                Some(live_hk.id())
            }
            Err(error) => {
                eprintln!("注册 Live HUD 快捷键失败（将仅保留界面入口）：{error}");
                None
            }
        };

        let shot_id = shot_hk.id();
        let running = Arc::new(AtomicBool::new(true));
        let thread_running = Arc::clone(&running);
        thread::spawn(move || {
            while thread_running.load(Ordering::Relaxed) {
                if let Ok(event) =
                    GlobalHotKeyEvent::receiver().recv_timeout(Duration::from_millis(250))
                    && event.state == HotKeyState::Pressed
                {
                    if event.id == shot_id {
                        on_screenshot();
                    } else if live_id == Some(event.id) {
                        on_live_toggle();
                    }
                }
            }
        });
        Ok(Self {
            manager,
            registered,
            running,
        })
    }
}

impl Drop for DesktopShortcuts {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        for hk in &self.registered {
            let _ = self.manager.unregister(*hk);
        }
    }
}

fn screenshot_hotkey() -> HotKey {
    HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyA)
}

fn live_hud_hotkey() -> HotKey {
    HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Space)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_shortcut_is_control_shift_a() {
        assert_eq!(screenshot_hotkey().to_string(), "shift+control+KeyA");
    }

    #[test]
    fn live_hud_shortcut_is_control_shift_space() {
        assert_eq!(live_hud_hotkey().to_string(), "shift+control+Space");
    }
}
