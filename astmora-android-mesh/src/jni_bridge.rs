use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

use jni::{
    objects::{JClass, JString},
    sys::{jint, jstring},
    JNIEnv,
};
use serde_json::json;

use crate::{
    engine::{AndroidMeshEngine, EmbeddedServerHandle, DEFAULT_EMBEDDED_PORT},
    http_api::start_embedded_server,
};

struct GlobalEmbedded {
    rt: tokio::runtime::Runtime,
    handle: Mutex<Option<EmbeddedServerHandle>>,
    last_error: Mutex<String>,
}

static GLOBAL: OnceLock<GlobalEmbedded> = OnceLock::new();

fn global() -> &'static GlobalEmbedded {
    GLOBAL.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("astmora-mesh")
            .build()
            .expect("create tokio runtime for embedded Android mesh");
        GlobalEmbedded {
            rt,
            handle: Mutex::new(None),
            last_error: Mutex::new(String::new()),
        }
    })
}

fn set_last_error(msg: impl Into<String>) {
    if let Ok(mut g) = global().last_error.lock() {
        *g = msg.into();
    }
}

fn jstring_out(env: &mut JNIEnv, text: &str) -> jstring {
    env.new_string(text)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeStart(
    mut env: JNIEnv,
    _class: JClass,
    data_dir: JString,
    preferred_port: jint,
    device_name: JString,
) -> jint {
    let g = global();
    if let Ok(guard) = g.handle.lock() {
        if let Some(ref existing) = *guard {
            return existing.port() as jint;
        }
    }

    let dir_str: String = match env.get_string(&data_dir) {
        Ok(s) => s.into(),
        Err(e) => {
            set_last_error(format!("invalid dataDir string: {e}"));
            return -1;
        }
    };
    let name_str: String = env
        .get_string(&device_name)
        .map(Into::into)
        .unwrap_or_else(|_| "Android".to_owned());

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
            if let Ok(mut guard) = g.handle.lock() {
                *guard = Some(handle);
            }
            set_last_error("");
            bound_port
        }
        Err(err) => {
            set_last_error(err);
            -1
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeAttachTunFd(
    mut env: JNIEnv,
    _class: JClass,
    raw_fd: jint,
    interface_name: JString,
    mtu: jint,
) -> jstring {
    let g = global();
    let engine = match g.handle.lock().ok().and_then(|guard| {
        guard.as_ref().map(|h| h.engine.clone())
    }) {
        Some(e) => e,
        None => {
            if raw_fd >= 0 {
                unsafe {
                    libc::close(raw_fd);
                }
            }
            return jstring_out(&mut env, &json!({ "error": "内置组网引擎尚未启动" }).to_string());
        }
    };

    let if_name: String = env
        .get_string(&interface_name)
        .map(Into::into)
        .unwrap_or_else(|_| "tun0".to_owned());
    let mtu_u16 = if mtu >= 576 && mtu <= 65535 {
        mtu as u16
    } else {
        1380
    };

    let res = g
        .rt
        .block_on(engine.attach_tun_fd(raw_fd, if_name, mtu_u16));
    let payload = match res {
        Ok(snap) => serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_owned()),
        Err(err) => json!({ "error": err }).to_string(),
    };
    jstring_out(&mut env, &payload)
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeDetachTun(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let g = global();
    let engine = g
        .handle
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|h| h.engine.clone()));
    let payload = match engine {
        Some(e) => {
            let snap = g.rt.block_on(e.detach_tun());
            serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_owned())
        }
        None => json!({ "enabled": false, "running": false }).to_string(),
    };
    jstring_out(&mut env, &payload)
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeNotifyNetworkChange(
    _env: JNIEnv,
    _class: JClass,
) {
    let g = global();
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
}

#[no_mangle]
pub extern "system" fn Java_ai_astmora_workbench_EmbeddedMeshNative_nativeGetLastError(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let msg = global()
        .last_error
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    jstring_out(&mut env, &msg)
}
