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

struct ScreenshotShortcut {
    manager: GlobalHotKeyManager,
    hotkey: HotKey,
    running: Arc<AtomicBool>,
}

thread_local! {
    static SCREENSHOT_SHORTCUT: RefCell<Option<ScreenshotShortcut>> = const { RefCell::new(None) };
}

pub fn install_screenshot_shortcut<F>(on_trigger: F) -> Result<(), String>
where
    F: FnMut() + Send + 'static,
{
    let shortcut = ScreenshotShortcut::register(on_trigger)?;
    SCREENSHOT_SHORTCUT.with(|slot| {
        *slot.borrow_mut() = Some(shortcut);
    });
    Ok(())
}

impl ScreenshotShortcut {
    pub fn register<F>(mut on_trigger: F) -> Result<Self, String>
    where
        F: FnMut() + Send + 'static,
    {
        let manager =
            GlobalHotKeyManager::new().map_err(|error| format!("创建快捷键管理器失败：{error}"))?;
        let hotkey = screenshot_hotkey();
        manager
            .register(hotkey)
            .map_err(|error| format!("注册截图快捷键失败：{error}"))?;
        let running = Arc::new(AtomicBool::new(true));
        let thread_running = Arc::clone(&running);
        thread::spawn(move || {
            while thread_running.load(Ordering::Relaxed) {
                if let Ok(event) =
                    GlobalHotKeyEvent::receiver().recv_timeout(Duration::from_millis(250))
                    && event.id == hotkey.id()
                    && event.state == HotKeyState::Pressed
                {
                    on_trigger();
                }
            }
        });
        Ok(Self {
            manager,
            hotkey,
            running,
        })
    }
}

impl Drop for ScreenshotShortcut {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        let _ = self.manager.unregister(self.hotkey);
    }
}

fn screenshot_hotkey() -> HotKey {
    HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyA)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_shortcut_is_control_shift_a() {
        assert_eq!(screenshot_hotkey().to_string(), "shift+control+KeyA");
    }
}
