use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

use jni::{
    objects::{JClass, JString},
    sys::{jint, jstring},
    JNIEnv,
};
use serde_json::json;
use tracing::error;

use crate::{
    engine::{AndroidMeshEngine, EmbeddedServerHandle, RawFdGuard, DEFAULT_EMBEDDED_PORT},
    http_api::start_embedded_server,
};

struct GlobalEmbedded {
    rt: tokio::runtime::Runtime,
    /// Serializes `nativeStart` so concurrent callers never bind two servers and leak one.
    init_lock: Mutex<()>,
    handle: Mutex<Option<EmbeddedServerHandle>>,
    last_error: Mutex<String>,
}

static GLOBAL: OnceLock<Result<GlobalEmbedded, String>> = OnceLock::new();
static FALLBACK_LAST_ERROR: Mutex<String> = Mutex::new(String::new());

fn global() -> Result<&'static GlobalEmbedded, String> {
    GLOBAL
        .get_or_init(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("astmora-mesh")
                .build()
                .map_err(|e| format!("create tokio runtime for embedded Android mesh: {e}"))?;
            Ok(GlobalEmbedded {
                rt,
                init_lock: Mutex::new(()),
                handle: Mutex::new(None),
                last_error: Mutex::new(String::new()),
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn set_last_error(msg: impl Into<String>) {
    let text = msg.into();
    match global() {
        Ok(g) => {
            if let Ok(mut guard) = g.last_error.lock() {
                *guard = text;
            }
        }
        Err(_) => {
            if let Ok(mut guard) = FALLBACK_LAST_ERROR.lock() {
                *guard = text;
            }
        }
    }
}

fn get_last_error() -> String {
    match global() {
        Ok(g) => g
            .last_error
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default(),
        Err(init_err) => FALLBACK_LAST_ERROR
            .lock()
            .ok()
            .filter(|s| !s.is_empty())
            .map(|s| s.clone())
            .unwrap_or(init_err),
    }
}

fn read_jstring_opt(env: &mut JNIEnv, s: &JString) -> Result<String, String> {
    if s.as_raw().is_null() {
        return Err("null string argument".to_owned());
    }
    match env.get_string(s) {
        Ok(java_str) => Ok(java_str.into()),
        Err(e) => {
            let _ = env.exception_clear();
            Err(e.to_string())
        }
    }
}

fn jstring_out(env: &mut JNIEnv, text: &str) -> jstring {
    match env.new_string(text) {
        Ok(s) => s.into_raw(),
        Err(_) => {
            let _ = env.exception_clear();
            std::ptr::null_mut()
        }
    }
}

fn jstring_out_safe(env: &mut JNIEnv, text: &str) -> jstring {
    catch_unwind(AssertUnwindSafe(|| jstring_out(env, text))).unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeStart(
    mut env: JNIEnv,
    _class: JClass,
    data_dir: JString,
    preferred_port: jint,
    device_name: JString,
) -> jint {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let g = match global() {
            Ok(g) => g,
            Err(err) => {
                set_last_error(err);
                return -1;
            }
        };

        let _init_guard = g.init_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(guard) = g.handle.lock() {
            if let Some(ref existing) = *guard {
                return existing.port() as jint;
            }
        }

        let dir_str = match read_jstring_opt(&mut env, &data_dir) {
            Ok(s) if !s.trim().is_empty() => s,
            Ok(_) => {
                set_last_error("invalid dataDir string: empty");
                return -1;
            }
            Err(e) => {
                set_last_error(format!("invalid dataDir string: {e}"));
                return -1;
            }
        };
        let name_str = read_jstring_opt(&mut env, &device_name)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Android".to_owned());

        let port = if preferred_port > 0 && preferred_port <= 65535 {
            preferred_port as u16
        } else {
            DEFAULT_EMBEDDED_PORT
        };

        let engine = match AndroidMeshEngine::open(PathBuf::from(dir_str), &name_str) {
            Ok(e) => e,
            Err(err) => {
                set_last_error(err);
                return -1;
            }
        };

        let started = g.rt.block_on(start_embedded_server(engine, port));
        match started {
            Ok(handle) => {
                let bound_port = handle.port() as jint;
                let mut guard = g.handle.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some(handle);
                drop(guard);
                set_last_error("");
                bound_port
            }
            Err(err) => {
                set_last_error(err);
                -1
            }
        }
    }));

    match res {
        Ok(port) => port,
        Err(_) => {
            error!("panic caught in EmbeddedMeshNative.nativeStart");
            set_last_error("内置组网引擎启动时发生内部异常");
            -1
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeGetAuthToken(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let token = match catch_unwind(AssertUnwindSafe(|| {
        let Ok(g) = global() else {
            return String::new();
        };
        g.handle
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|h| h.auth_token().to_owned()))
            .unwrap_or_default()
    })) {
        Ok(tok) => tok,
        Err(_) => {
            error!("panic caught in EmbeddedMeshNative.nativeGetAuthToken");
            String::new()
        }
    };
    jstring_out_safe(&mut env, &token)
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeAttachTunFd(
    mut env: JNIEnv,
    _class: JClass,
    raw_fd: jint,
    interface_name: JString,
    mtu: jint,
) -> jstring {
    let payload = match catch_unwind(AssertUnwindSafe(|| {
        // Guard `raw_fd` at the very start so no early exit, JNI error, or panic can leak it.
        let mut fd_guard = RawFdGuard::new(raw_fd);
        let if_name = read_jstring_opt(&mut env, &interface_name)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "tun0".to_owned());

        let g = match global() {
            Ok(g) => g,
            Err(err) => {
                return json!({ "error": format!("内置组网引擎初始化失败：{err}") }).to_string();
            }
        };
        let engine = match g
            .handle
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|h| h.engine.clone()))
        {
            Some(e) => e,
            None => {
                return json!({ "error": "内置组网引擎尚未启动" }).to_string();
            }
        };

        let mtu_u16 = if (576..=65535).contains(&mtu) {
            mtu as u16
        } else {
            1380
        };

        let handed_fd = fd_guard.take().unwrap_or(-1);
        let res = g
            .rt
            .block_on(engine.attach_tun_fd(handed_fd, if_name, mtu_u16));
        match res {
            Ok(snap) => serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_owned()),
            Err(err) => json!({ "error": err }).to_string(),
        }
    })) {
        Ok(s) => s,
        Err(_) => {
            error!("panic caught in EmbeddedMeshNative.nativeAttachTunFd");
            json!({ "error": "挂载 VPN 虚拟网卡时发生内部异常" }).to_string()
        }
    };
    jstring_out_safe(&mut env, &payload)
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeDetachTun(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let payload = match catch_unwind(AssertUnwindSafe(|| {
        let Ok(g) = global() else {
            return json!({ "enabled": false, "running": false }).to_string();
        };
        let engine = g
            .handle
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|h| h.engine.clone()));
        match engine {
            Some(e) => {
                let snap = g.rt.block_on(e.detach_tun());
                serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_owned())
            }
            None => json!({ "enabled": false, "running": false }).to_string(),
        }
    })) {
        Ok(s) => s,
        Err(_) => {
            error!("panic caught in EmbeddedMeshNative.nativeDetachTun");
            json!({ "enabled": false, "running": false, "error": "关闭 VPN 虚拟网卡时发生内部异常" })
                .to_string()
        }
    };
    jstring_out_safe(&mut env, &payload)
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeNotifyNetworkChange(
    _env: JNIEnv,
    _class: JClass,
) {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Ok(g) = global() else {
            return;
        };
        let engine = g
            .handle
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|h| h.engine.clone()));
        if let Some(e) = engine {
            g.rt.spawn(async move {
                e.notify_network_change().await;
            });
        }
    }));
    if res.is_err() {
        error!("panic caught in EmbeddedMeshNative.nativeNotifyNetworkChange");
    }
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeGetLastError(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let msg = match catch_unwind(AssertUnwindSafe(get_last_error)) {
        Ok(s) => s,
        Err(_) => {
            error!("panic caught in EmbeddedMeshNative.nativeGetLastError");
            "获取引擎错误信息时发生内部异常".to_owned()
        }
    };
    jstring_out_safe(&mut env, &msg)
}
