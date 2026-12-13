//! Mobile (Android / HarmonyOS) remote-control bridge.
//!
//! Supports two transparent execution backends:
//! 1. Local privileged shell host daemon (`AstmoraShellHostMain`) on `127.0.0.1:46566`
//!    (used on rooted Android / Linux chroot hosts such as KernelSU/Magisk nodes).
//! 2. In-process JNI poll queue (`take_mobile_action` / `complete_mobile_action`)
//!    used when embedded inside an Android/HarmonyOS app process.

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use uuid::Uuid;

const DEFAULT_SHELL_HOST_PORT: u16 = 46566;

struct PendingMobileAction {
    request_id: String,
    action: String,
    params: Value,
}

struct MobileActionQueue {
    queue: VecDeque<PendingMobileAction>,
    waiters: HashMap<String, std::sync::mpsc::SyncSender<Result<Value, String>>>,
}

static QUEUE: LazyLock<Mutex<MobileActionQueue>> = LazyLock::new(|| {
    Mutex::new(MobileActionQueue {
        queue: VecDeque::new(),
        waiters: HashMap::new(),
    })
});
static CV: Condvar = Condvar::new();
static HAS_JNI_POLLER: AtomicBool = AtomicBool::new(false);

pub(crate) fn shell_host_addr() -> String {
    let port = std::env::var("ASTMORA_SHELL_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|p| *p > 0)
        .unwrap_or(DEFAULT_SHELL_HOST_PORT);
    format!("127.0.0.1:{port}")
}

fn map_action_to_shell_cmd(action: &str) -> Option<&'static str> {
    match action.trim() {
        "screen.capture" | "shell.screencap" => Some("shell.screencap"),
        "input.action" | "shell.input" => Some("shell.input"),
        "device.status" | "shell.status" => Some("shell.status"),
        "apps.list" | "android.apps" | "shell.apps" | "list_apps" => Some("android.apps"),
        "virtual.list" => Some("virtual.list"),
        "virtual.open" => Some("virtual.open"),
        "virtual.show" => Some("virtual.show"),
        "virtual.close" => Some("virtual.close"),
        "virtual.resize" => Some("virtual.resize"),
        "virtual.mute" => Some("virtual.mute"),
        "virtual.close_if_main_foreground" => Some("virtual.close_if_main_foreground"),
        _ => None,
    }
}

fn normalize_shell_response(action: &str, mut val: Value) -> Result<Value, String> {
    if val.get("ok").and_then(Value::as_bool) == Some(false) {
        let msg = val
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Android Shell Host 执行失败")
            .to_owned();
        return Err(msg);
    }

    if matches!(action.trim(), "screen.capture" | "shell.screencap") {
        if let Some(obj) = val.as_object_mut() {
            if !obj.contains_key("image_b64") {
                if let Some(b64) = obj.get("imageBase64").cloned() {
                    obj.insert("image_b64".to_owned(), b64);
                }
            }
            if !obj.contains_key("width") {
                if let Some(w) = obj.get("imageWidth").or_else(|| obj.get("screenWidth")).cloned() {
                    obj.insert("width".to_owned(), w);
                }
            }
            if !obj.contains_key("height") {
                if let Some(h) = obj.get("imageHeight").or_else(|| obj.get("screenHeight")).cloned() {
                    obj.insert("height".to_owned(), h);
                }
            }
            if !obj.contains_key("screen_width") {
                if let Some(sw) = obj.get("screenWidth").or_else(|| obj.get("width")).cloned() {
                    obj.insert("screen_width".to_owned(), sw);
                }
            }
            if !obj.contains_key("screen_height") {
                if let Some(sh) = obj.get("screenHeight").or_else(|| obj.get("height")).cloned() {
                    obj.insert("screen_height".to_owned(), sh);
                }
            }
            if !obj.contains_key("display_id") {
                if let Some(did) = obj.get("displayId").cloned() {
                    obj.insert("display_id".to_owned(), did);
                }
            }
        }
    }

    Ok(val)
}

async fn try_dispatch_via_shell_host(
    action: &str,
    params: &Value,
    timeout: Duration,
) -> Option<Result<Value, String>> {
    let addr = shell_host_addr();
    let connect_timeout = Duration::from_millis(1200).min(timeout);
    let stream = match tokio::time::timeout(connect_timeout, TcpStream::connect(&addr)).await {
        Ok(Ok(s)) => s,
        Ok(Err(_)) | Err(_) => return None,
    };

    let (cmd, effective_params) = match action.trim() {
        "clipboard.get" => ("shell.input", json!({ "operation": "clipboard_get" })),
        "clipboard.set" => {
            let mut obj = params.as_object().cloned().unwrap_or_default();
            obj.insert("operation".to_owned(), json!("clipboard_set"));
            ("shell.input", Value::Object(obj))
        }
        other => match map_action_to_shell_cmd(other) {
            Some(c) => (c, params.clone()),
            None => {
                // Shell host is alive, but does not directly expose OCR/accessibility tree.
                // When no in-process JNI poller is active, gracefully fall back for screen/action
                // calls so Mesh-connected Android phones work out of the box with `ui.screen` / `ui.action`.
                if !HAS_JNI_POLLER.load(Ordering::Acquire) {
                    match other {
                        "ui.screen" | "ui.capture" => ("shell.screencap", params.clone()),
                        "ui.action" => ("shell.input", params.clone()),
                        _ => {
                            return Some(Err(format!(
                                "当前 Android Shell Host 暂不支持 {action} 动作"
                            )));
                        }
                    }
                } else {
                    return None;
                }
            }
        },
    };

    let _ = stream.set_nodelay(true);
    let request = json!({
        "cmd": cmd,
        "arguments": effective_params,
    });
    let mut line = match serde_json::to_string(&request) {
        Ok(s) => s,
        Err(err) => return Some(Err(format!("序列化控制指令失败：{err}"))),
    };
    line.push('\n');

    let io_future = async {
        let (read_half, mut write_half) = stream.into_split();
        write_half
            .write_all(line.as_bytes())
            .await
            .map_err(|err| format!("发送控制指令到 astmora_shell 失败：{err}"))?;
        write_half
            .flush()
            .await
            .map_err(|err| format!("刷新 astmora_shell 连接失败：{err}"))?;

        let mut reader = BufReader::new(read_half);
        let mut resp_line = String::new();
        let n = reader
            .read_line(&mut resp_line)
            .await
            .map_err(|err| format!("读取 astmora_shell 响应失败：{err}"))?;
        if n == 0 || resp_line.trim().is_empty() {
            return Err("astmora_shell 未返回响应".to_owned());
        }
        let parsed: Value = serde_json::from_str(resp_line.trim())
            .map_err(|err| format!("解析 astmora_shell 响应失败：{err}"))?;
        normalize_shell_response(action, parsed)
    };

    match tokio::time::timeout(timeout, io_future).await {
        Ok(result) => Some(result),
        Err(_) => Some(Err(format!(
            "Android Shell Host 执行 {cmd} 超时（{}s）",
            timeout.as_secs()
        ))),
    }
}

pub async fn dispatch_mobile_action(
    action: &str,
    params: &Value,
    timeout: Duration,
) -> Result<Value, String> {
    if let Some(shell_result) = try_dispatch_via_shell_host(action, params, timeout).await {
        return shell_result;
    }

    let action = action.to_owned();
    let params = params.clone();
    tokio::task::spawn_blocking(move || {
        let request_id = Uuid::now_v7().simple().to_string();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        {
            let mut guard = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            if guard.queue.len() >= 8 {
                return Err("mobile remote executor queue is busy".to_owned());
            }
            guard.waiters.insert(request_id.clone(), tx);
            guard.queue.push_back(PendingMobileAction {
                request_id: request_id.clone(),
                action,
                params,
            });
        }
        CV.notify_one();
        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(_) => {
                QUEUE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .waiters
                    .remove(&request_id);
                Err("Android 远程执行器超时未响应（请确认已启动 astmora_shell 或已开启无障碍权限）".to_owned())
            }
        }
    })
    .await
    .map_err(|e| format!("mobile executor task failed: {e}"))?
}

/// Polled by Android executor thread to receive the next queued remote control action.
pub fn take_mobile_action(wait_ms: u64) -> Option<String> {
    HAS_JNI_POLLER.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let mut guard = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(req) = guard.queue.pop_front() {
            return serde_json::to_string(&json!({
                "request_id": req.request_id,
                "action": req.action,
                "params": req.params,
            }))
            .ok();
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let (next, timeout) = CV
            .wait_timeout(guard, deadline.saturating_duration_since(now))
            .unwrap_or_else(|e| e.into_inner());
        guard = next;
        if timeout.timed_out() && guard.queue.is_empty() {
            return None;
        }
    }
}

/// Completes a request previously returned by [`take_mobile_action`].
pub fn complete_mobile_action(request_id: &str, result_json: &str) -> bool {
    let outcome = match serde_json::from_str::<Value>(result_json) {
        Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => {
            Ok(val.get("result").cloned().unwrap_or_else(|| json!({})))
        }
        Ok(val) => Err(val
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("mobile remote action failed")
            .to_owned()),
        Err(err) => Err(format!("invalid mobile executor result JSON: {err}")),
    };
    let waiter = QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .waiters
        .remove(request_id);
    if let Some(tx) = waiter {
        let _ = tx.send(outcome);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_shell_screencap_camel_case_fields() {
        let raw = json!({
            "ok": true,
            "displayId": 2,
            "screenWidth": 1080,
            "screenHeight": 2400,
            "imageWidth": 540,
            "imageHeight": 1200,
            "mime": "image/jpeg",
            "imageBase64": "AAAA"
        });
        let norm = normalize_shell_response("screen.capture", raw).expect("normalize");
        assert_eq!(norm["image_b64"], "AAAA");
        assert_eq!(norm["width"], 540);
        assert_eq!(norm["height"], 1200);
        assert_eq!(norm["screen_width"], 1080);
        assert_eq!(norm["screen_height"], 2400);
        assert_eq!(norm["display_id"], 2);
    }

    #[test]
    fn maps_mobile_actions_to_shell_commands() {
        assert_eq!(map_action_to_shell_cmd("screen.capture"), Some("shell.screencap"));
        assert_eq!(map_action_to_shell_cmd("input.action"), Some("shell.input"));
        assert_eq!(map_action_to_shell_cmd("virtual.list"), Some("virtual.list"));
        assert_eq!(map_action_to_shell_cmd("apps.list"), Some("android.apps"));
        assert_eq!(map_action_to_shell_cmd("clipboard.get"), None);
    }
}
