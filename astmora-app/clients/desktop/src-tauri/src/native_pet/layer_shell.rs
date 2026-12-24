//! Runtime-loaded FFI bindings to `libgtk-layer-shell.so` (`zwlr_layer_shell_v1`).
//!
//! Loads `libgtk-layer-shell.so.0` (falling back to `libgtk-layer-shell.so`) via `dlopen`/`dlsym`
//! at runtime so the unified desktop binary still launches cleanly on Linux desktops that do not
//! have `gtk-layer-shell` installed, falling back to normal keep-above floating GTK windows.

use std::{
    ffi::{c_char, c_int, c_void, CString},
    sync::OnceLock,
};

use gtk::glib::translate::ToGlibPtr;

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Background = 0,
    Bottom = 1,
    Top = 2,
    Overlay = 3,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left = 0,
    Right = 1,
    Top = 2,
    Bottom = 3,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardMode {
    None = 0,
    Exclusive = 1,
    OnDemand = 2,
}

#[cfg(target_os = "linux")]
mod sys {
    use super::*;

    const RTLD_LAZY: c_int = 0x0001;
    const RTLD_LOCAL: c_int = 0x0000;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    pub(super) struct LayerShellApi {
        pub is_supported: unsafe extern "C" fn() -> c_int,
        pub init_for_window: unsafe extern "C" fn(*mut c_void),
        pub set_namespace: unsafe extern "C" fn(*mut c_void, *const c_char),
        pub set_layer: unsafe extern "C" fn(*mut c_void, c_int),
        pub set_anchor: unsafe extern "C" fn(*mut c_void, c_int, c_int),
        pub set_margin: unsafe extern "C" fn(*mut c_void, c_int, c_int),
        pub set_exclusive_zone: unsafe extern "C" fn(*mut c_void, c_int),
        pub set_keyboard_mode: unsafe extern "C" fn(*mut c_void, c_int),
        pub set_monitor: Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>,
    }

    unsafe fn resolve_sym<T: Copy>(handle: *mut c_void, name: &[u8]) -> Option<T> {
        let sym_name = CString::new(name).ok()?;
        let ptr = unsafe { dlsym(handle, sym_name.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&ptr) })
    }

    fn load_api() -> Option<LayerShellApi> {
        for candidate in [c"libgtk-layer-shell.so.0", c"libgtk-layer-shell.so"] {
            let handle = unsafe { dlopen(candidate.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
            if handle.is_null() {
                continue;
            }
            let api = unsafe {
                Some(LayerShellApi {
                    is_supported: resolve_sym(handle, b"gtk_layer_is_supported")?,
                    init_for_window: resolve_sym(handle, b"gtk_layer_init_for_window")?,
                    set_namespace: resolve_sym(handle, b"gtk_layer_set_namespace")?,
                    set_layer: resolve_sym(handle, b"gtk_layer_set_layer")?,
                    set_anchor: resolve_sym(handle, b"gtk_layer_set_anchor")?,
                    set_margin: resolve_sym(handle, b"gtk_layer_set_margin")?,
                    set_exclusive_zone: resolve_sym(handle, b"gtk_layer_set_exclusive_zone")?,
                    set_keyboard_mode: resolve_sym(handle, b"gtk_layer_set_keyboard_mode")?,
                    set_monitor: resolve_sym(handle, b"gtk_layer_set_monitor"),
                })
            };
            if api.is_some() {
                return api;
            }
        }
        None
    }

    pub(super) fn api() -> Option<&'static LayerShellApi> {
        static API: OnceLock<Option<LayerShellApi>> = OnceLock::new();
        API.get_or_init(load_api).as_ref()
    }
}

pub fn is_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        return sys::api()
            .map(|api| unsafe { (api.is_supported)() != 0 })
            .unwrap_or(false);
    }
    #[cfg(not(target_os = "linux"))]
    false
}

#[cfg(target_os = "linux")]
fn win_ptr(window: &gtk::Window) -> *mut c_void {
    let stash = ToGlibPtr::<*mut gtk::ffi::GtkWindow>::to_glib_none(window);
    stash.0 as *mut c_void
}

pub fn init_for_window(window: &gtk::Window) {
    #[cfg(target_os = "linux")]
    if let Some(api) = sys::api() {
        unsafe { (api.init_for_window)(win_ptr(window)) };
    }
    #[cfg(not(target_os = "linux"))]
    let _ = window;
}

pub fn set_namespace(window: &gtk::Window, namespace: &str) {
    #[cfg(target_os = "linux")]
    if let Some(api) = sys::api() {
        if let Ok(cstr) = CString::new(namespace) {
            unsafe { (api.set_namespace)(win_ptr(window), cstr.as_ptr()) };
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (window, namespace);
}

pub fn set_layer(window: &gtk::Window, layer: Layer) {
    #[cfg(target_os = "linux")]
    if let Some(api) = sys::api() {
        unsafe { (api.set_layer)(win_ptr(window), layer as c_int) };
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (window, layer);
}

pub fn set_anchor(window: &gtk::Window, edge: Edge, anchor: bool) {
    #[cfg(target_os = "linux")]
    if let Some(api) = sys::api() {
        unsafe { (api.set_anchor)(win_ptr(window), edge as c_int, c_int::from(anchor)) };
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (window, edge, anchor);
}

pub fn set_margin(window: &gtk::Window, edge: Edge, margin: i32) {
    #[cfg(target_os = "linux")]
    if let Some(api) = sys::api() {
        unsafe { (api.set_margin)(win_ptr(window), edge as c_int, margin as c_int) };
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (window, edge, margin);
}

pub fn set_exclusive_zone(window: &gtk::Window, zone: i32) {
    #[cfg(target_os = "linux")]
    if let Some(api) = sys::api() {
        unsafe { (api.set_exclusive_zone)(win_ptr(window), zone as c_int) };
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (window, zone);
}

pub fn set_keyboard_mode(window: &gtk::Window, mode: KeyboardMode) {
    #[cfg(target_os = "linux")]
    if let Some(api) = sys::api() {
        unsafe { (api.set_keyboard_mode)(win_ptr(window), mode as c_int) };
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (window, mode);
}

pub fn set_monitor(window: &gtk::Window, monitor: &gdk::Monitor) -> bool {
    #[cfg(target_os = "linux")]
    if let Some(api) = sys::api() {
        if let Some(f) = api.set_monitor {
            let mon_ptr =
                ToGlibPtr::<*mut gdk::ffi::GdkMonitor>::to_glib_none(monitor).0 as *mut c_void;
            unsafe { f(win_ptr(window), mon_ptr) };
            return true;
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (window, monitor);
    false
}
