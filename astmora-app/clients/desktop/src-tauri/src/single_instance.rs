//! Lightweight single-instance guard for the desktop shell.
//! On Linux/Unix, binds a per-user Unix domain socket in `$XDG_RUNTIME_DIR` (or `/tmp`).
//! If a previous live instance is already listening, sends `"focus"` to raise its main
//! window and exits the duplicate launch cleanly so stale WebKitGTK processes never pile up.

#[cfg(unix)]
mod unix_impl {
    use std::{
        io::{Read, Write},
        os::unix::net::{UnixListener, UnixStream},
        path::PathBuf,
        time::Duration,
    };

    use tauri::{AppHandle, Manager};

    fn socket_path() -> PathBuf {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        let uid = std::env::var("UID")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                std::fs::read_to_string("/proc/self/status")
                    .ok()
                    .and_then(|txt| {
                        txt.lines()
                            .find(|l| l.starts_with("Uid:"))
                            .and_then(|l| l.split_whitespace().nth(1))
                            .map(ToOwned::to_owned)
                    })
                    .unwrap_or_else(|| "user".to_owned())
            });
        dir.join(format!("astmora-desktop-{uid}.sock"))
    }

    pub struct SingleInstanceGuard {
        path: PathBuf,
        listener: Option<UnixListener>,
    }

    impl SingleInstanceGuard {
        /// Attempts to claim the single-instance socket.
        /// Returns `Some(guard)` if this process is the primary instance, or `None` if an
        /// existing live instance was notified to focus and this process should exit.
        pub fn acquire() -> Option<Self> {
            // Allow opt-out for automated multi-window debugging if explicitly requested.
            if std::env::var("ASTMORA_ALLOW_MULTI_INSTANCE")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false)
            {
                return Some(Self {
                    path: PathBuf::new(),
                    listener: None,
                });
            }

            let path = socket_path();
            if path.exists() {
                if let Ok(mut stream) = UnixStream::connect(&path) {
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
                    let _ = stream.write_all(b"focus\n");
                    let _ = stream.flush();
                    return None;
                }
                // Stale socket file from a crashed process — remove and reclaim.
                let _ = std::fs::remove_file(&path);
            }

            match UnixListener::bind(&path) {
                Ok(listener) => Some(Self {
                    path,
                    listener: Some(listener),
                }),
                Err(_) => {
                    // Race condition: another instance just bound it; try waking it.
                    if let Ok(mut stream) = UnixStream::connect(&path) {
                        let _ = stream.write_all(b"focus\n");
                        return None;
                    }
                    Some(Self {
                        path: PathBuf::new(),
                        listener: None,
                    })
                }
            }
        }

        pub fn send_screenshot_trigger() -> bool {
            let path = socket_path();
            if !path.exists() {
                return false;
            }
            if let Ok(mut stream) = UnixStream::connect(&path) {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
                if stream.write_all(b"screenshot\n").is_ok() {
                    let _ = stream.flush();
                    return true;
                }
            }
            false
        }

        pub fn start_listener(&mut self, app: AppHandle) {
            let Some(listener) = self.listener.take() else {
                return;
            };
            std::thread::Builder::new()
                .name("astmora-single-instance".into())
                .spawn(move || {
                    for stream in listener.incoming().flatten() {
                        let mut s = stream;
                        let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
                        let mut buf = [0u8; 64];
                        let n = s.read(&mut buf).unwrap_or(0);
                        let msg = String::from_utf8_lossy(&buf[..n]);
                        if msg.contains("screenshot") {
                            crate::spawn_pet_region_screenshot(app.clone());
                        } else if msg.trim().is_empty() || msg.contains("focus") {
                            let handle = app.clone();
                            let _ = app.run_on_main_thread(move || {
                                if let Some(win) = handle.get_webview_window("main") {
                                    let _ = win.unminimize();
                                    let _ = win.show();
                                    let _ = win.set_focus();
                                }
                            });
                        }
                    }
                })
                .ok();
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            if !self.path.as_os_str().is_empty() {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

#[cfg(not(unix))]
mod fallback_impl {
    use tauri::AppHandle;

    pub struct SingleInstanceGuard;

    impl SingleInstanceGuard {
        pub fn acquire() -> Option<Self> {
            Some(Self)
        }

        pub fn start_listener(&mut self, _app: AppHandle) {}
    }
}

#[cfg(unix)]
pub use unix_impl::SingleInstanceGuard;
#[cfg(not(unix))]
pub use fallback_impl::SingleInstanceGuard;
