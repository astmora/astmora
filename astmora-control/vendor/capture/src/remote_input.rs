//! Linux 远程键鼠输入注入：优先通过 Wayland `zwlr_virtual_pointer_v1`（按显示器映射）+ `/dev/uinput` 键盘注入，
//! 若合成器未提供虚拟指针协议则回退 `/dev/uinput` 指针。

use anyhow::{anyhow, Context, Result};
use std::collections::HashSet;
use std::io::Write as _;
use std::os::fd::{AsFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use wayland_client::protocol::wl_keyboard;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::{self, ZwpVirtualKeyboardManagerV1},
    zwp_virtual_keyboard_v1::{self, ZwpVirtualKeyboardV1},
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::{self, ZwlrVirtualPointerManagerV1},
    zwlr_virtual_pointer_v1::{self, ZwlrVirtualPointerV1},
};
use wire::input::{InputEvent, MouseButton};

pub const AI_SEAT_NAME: &str = "seat-ai";

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;

const SYN_REPORT: u16 = 0x00;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_WHEEL: u16 = 0x08;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;

const BUS_VIRTUAL: u16 = 0x06;
const UINPUT_BASE: u8 = b'U';

const fn io(ty: u8, nr: u8) -> libc::Ioctl {
    (((ty as u32) << 8) | (nr as u32)) as libc::Ioctl
}

const fn iow<T>(ty: u8, nr: u8) -> libc::Ioctl {
    ((1u32 << 30)
        | ((std::mem::size_of::<T>() as u32) << 16)
        | ((ty as u32) << 8)
        | (nr as u32)) as libc::Ioctl
}

const UI_DEV_CREATE: libc::Ioctl = io(UINPUT_BASE, 1);
const UI_DEV_DESTROY: libc::Ioctl = io(UINPUT_BASE, 2);
const UI_DEV_SETUP: libc::Ioctl = iow::<libc::uinput_setup>(UINPUT_BASE, 3);
const UI_ABS_SETUP: libc::Ioctl = iow::<libc::uinput_abs_setup>(UINPUT_BASE, 4);
const UI_SET_EVBIT: libc::Ioctl = iow::<libc::c_int>(UINPUT_BASE, 100);
const UI_SET_KEYBIT: libc::Ioctl = iow::<libc::c_int>(UINPUT_BASE, 101);
const UI_SET_RELBIT: libc::Ioctl = iow::<libc::c_int>(UINPUT_BASE, 102);
const UI_SET_ABSBIT: libc::Ioctl = iow::<libc::c_int>(UINPUT_BASE, 103);

/// 将协议层 IBM Set-1 扫描码映射为 Linux evdev 键码。
pub(crate) fn set1_to_evdev(scan_code: u16) -> Option<u16> {
    if (scan_code & 0xff00) == 0 {
        return match scan_code {
            0x0001..=0x0053 | 0x0056..=0x0058 => Some(scan_code),
            _ => None,
        };
    }
    match scan_code {
        0xe01c => Some(96),  // KEY_KPENTER
        0xe01d => Some(97),  // KEY_RIGHTCTRL
        0xe035 => Some(98),  // KEY_KPSLASH
        0xe037 => Some(99),  // KEY_SYSRQ
        0xe038 => Some(100), // KEY_RIGHTALT
        0xe047 => Some(102), // KEY_HOME
        0xe048 => Some(103), // KEY_UP
        0xe049 => Some(104), // KEY_PAGEUP
        0xe04b => Some(105), // KEY_LEFT
        0xe04d => Some(106), // KEY_RIGHT
        0xe04f => Some(107), // KEY_END
        0xe050 => Some(108), // KEY_DOWN
        0xe051 => Some(109), // KEY_PAGEDOWN
        0xe052 => Some(110), // KEY_INSERT
        0xe053 => Some(111), // KEY_DELETE
        0xe05b => Some(125), // KEY_LEFTMETA
        0xe05c => Some(126), // KEY_RIGHTMETA
        0xe05d => Some(127), // KEY_COMPOSE
        _ => None,
    }
}

fn mouse_button_to_evdev(button: MouseButton) -> u16 {
    match button {
        MouseButton::Left => BTN_LEFT,
        MouseButton::Right => BTN_RIGHT,
        MouseButton::Middle => BTN_MIDDLE,
        MouseButton::Back => BTN_SIDE,
        MouseButton::Forward => BTN_EXTRA,
    }
}

struct UinputDevice {
    fd: RawFd,
}

impl UinputDevice {
    fn open_keyboard() -> Result<Self> {
        let fd = open_uinput_fd()?;
        let dev = Self { fd };
        dev.set_evbit(EV_SYN)?;
        dev.set_evbit(EV_KEY)?;
        for code in 1..=248 {
            dev.set_keybit(code)?;
        }
        dev.dev_setup("MoraDesk Virtual Keyboard", 0x4B42)?;
        dev.create()?;
        std::thread::sleep(Duration::from_millis(45));
        Ok(dev)
    }

    fn open_abs_pointer() -> Result<Self> {
        let fd = open_uinput_fd()?;
        let dev = Self { fd };
        dev.set_evbit(EV_SYN)?;
        dev.set_evbit(EV_KEY)?;
        for btn in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA] {
            dev.set_keybit(btn)?;
        }
        // Keep absolute pointer strictly free of REL_X/REL_Y so libinput maps EV_ABS 1:1 on Wayland.
        dev.set_evbit(EV_REL)?;
        dev.set_relbit(REL_WHEEL)?;
        dev.set_evbit(EV_ABS)?;
        dev.set_absbit(ABS_X)?;
        dev.set_absbit(ABS_Y)?;
        dev.abs_setup(ABS_X, 0, 65535)?;
        dev.abs_setup(ABS_Y, 0, 65535)?;
        dev.dev_setup("MoraDesk Virtual Abs Pointer", 0x5054)?;
        dev.create()?;
        std::thread::sleep(Duration::from_millis(45));
        Ok(dev)
    }

    fn open_rel_pointer() -> Result<Self> {
        let fd = open_uinput_fd()?;
        let dev = Self { fd };
        dev.set_evbit(EV_SYN)?;
        dev.set_evbit(EV_KEY)?;
        for btn in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA] {
            dev.set_keybit(btn)?;
        }
        dev.set_evbit(EV_REL)?;
        dev.set_relbit(REL_X)?;
        dev.set_relbit(REL_Y)?;
        dev.set_relbit(REL_WHEEL)?;
        dev.dev_setup("MoraDesk Virtual Rel Pointer", 0x5055)?;
        dev.create()?;
        std::thread::sleep(Duration::from_millis(45));
        Ok(dev)
    }

    fn set_evbit(&self, bit: u16) -> Result<()> {
        ioctl_int(self.fd, UI_SET_EVBIT, libc::c_int::from(bit), "UI_SET_EVBIT")
    }

    fn set_keybit(&self, bit: u16) -> Result<()> {
        ioctl_int(
            self.fd,
            UI_SET_KEYBIT,
            libc::c_int::from(bit),
            "UI_SET_KEYBIT",
        )
    }

    fn set_relbit(&self, bit: u16) -> Result<()> {
        ioctl_int(
            self.fd,
            UI_SET_RELBIT,
            libc::c_int::from(bit),
            "UI_SET_RELBIT",
        )
    }

    fn set_absbit(&self, bit: u16) -> Result<()> {
        ioctl_int(
            self.fd,
            UI_SET_ABSBIT,
            libc::c_int::from(bit),
            "UI_SET_ABSBIT",
        )
    }

    fn abs_setup(&self, code: u16, min: i32, max: i32) -> Result<()> {
        let setup = libc::uinput_abs_setup {
            code,
            absinfo: libc::input_absinfo {
                value: 0,
                minimum: min,
                maximum: max,
                fuzz: 0,
                flat: 0,
                resolution: 0,
            },
        };
        let rc = unsafe { libc::ioctl(self.fd, UI_ABS_SETUP, &setup) };
        if rc < 0 {
            return Err(std::io::Error::last_os_error()).context("UI_ABS_SETUP");
        }
        Ok(())
    }

    fn dev_setup(&self, name: &str, product: u16) -> Result<()> {
        let mut setup = libc::uinput_setup {
            id: libc::input_id {
                bustype: BUS_VIRTUAL,
                vendor: 0x4D52,
                product,
                version: 1,
            },
            name: [0; 80],
            ff_effects_max: 0,
        };
        let bytes = name.as_bytes();
        let copy_len = bytes.len().min(setup.name.len() - 1);
        for (dst, &b) in setup.name[..copy_len].iter_mut().zip(&bytes[..copy_len]) {
            *dst = b as libc::c_char;
        }
        let rc = unsafe { libc::ioctl(self.fd, UI_DEV_SETUP, &setup) };
        if rc < 0 {
            return Err(std::io::Error::last_os_error()).context("UI_DEV_SETUP");
        }
        Ok(())
    }

    fn create(&self) -> Result<()> {
        let rc = unsafe { libc::ioctl(self.fd, UI_DEV_CREATE) };
        if rc < 0 {
            return Err(std::io::Error::last_os_error()).context("UI_DEV_CREATE");
        }
        Ok(())
    }

    fn emit(&self, type_: u16, code: u16, value: i32) -> Result<()> {
        self.write_raw(&[
            make_input_event(type_, code, value),
            make_input_event(EV_SYN, SYN_REPORT, 0),
        ])
    }

    fn emit_pair(&self, type_: u16, c1: u16, v1: i32, c2: u16, v2: i32) -> Result<()> {
        self.write_raw(&[
            make_input_event(type_, c1, v1),
            make_input_event(type_, c2, v2),
            make_input_event(EV_SYN, SYN_REPORT, 0),
        ])
    }

    fn write_raw(&self, events: &[libc::input_event]) -> Result<()> {
        let ptr = events.as_ptr() as *const libc::c_void;
        let len = std::mem::size_of_val(events);
        let written = unsafe { libc::write(self.fd, ptr, len) };
        if written < 0 {
            return Err(std::io::Error::last_os_error()).context("写入 uinput 事件失败");
        }
        anyhow::ensure!(written as usize == len, "uinput 写入不完整");
        Ok(())
    }
}

impl Drop for UinputDevice {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::ioctl(self.fd, UI_DEV_DESTROY);
            libc::close(self.fd);
        }
    }
}

fn open_uinput_fd() -> Result<RawFd> {
    let path = c"/dev/uinput";
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_NONBLOCK) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("打开 /dev/uinput 失败");
    }
    Ok(fd)
}

fn ioctl_int(fd: RawFd, req: libc::Ioctl, val: libc::c_int, label: &'static str) -> Result<()> {
    let rc = unsafe { libc::ioctl(fd, req, val) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error()).context(label);
    }
    Ok(())
}

fn make_input_event(type_: u16, code: u16, value: i32) -> libc::input_event {
    let mut ev: libc::input_event = unsafe { std::mem::zeroed() };
    ev.type_ = type_;
    ev.code = code;
    ev.value = value;
    ev
}

struct WaylandOutputInfo {
    id: u32,
    proxy: WlOutput,
    name: Option<String>,
}

struct WaylandSeatInfo {
    id: u32,
    proxy: WlSeat,
    name: Option<String>,
}

#[derive(Default)]
struct PointerState {
    seats: Vec<WaylandSeatInfo>,
    manager: Option<ZwlrVirtualPointerManagerV1>,
    manager_version: u32,
    vk_manager: Option<ZwpVirtualKeyboardManagerV1>,
    outputs: Vec<WaylandOutputInfo>,
}

impl Dispatch<WlRegistry, ()> for PointerState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_seat" => {
                    let proxy = registry.bind(name, version.min(7), qh, name);
                    state.seats.push(WaylandSeatInfo {
                        id: name,
                        proxy,
                        name: None,
                    });
                }
                "zwlr_virtual_pointer_manager_v1" if state.manager.is_none() => {
                    let bound = version.min(2);
                    state.manager_version = bound;
                    state.manager = Some(registry.bind(name, bound, qh, ()));
                }
                "zwp_virtual_keyboard_manager_v1" if state.vk_manager.is_none() => {
                    state.vk_manager = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "wl_output" => {
                    let proxy = registry.bind(name, version.min(4), qh, name);
                    state.outputs.push(WaylandOutputInfo {
                        id: name,
                        proxy,
                        name: None,
                    });
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.outputs.retain(|o| o.id != name);
                state.seats.retain(|s| s.id != name);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, u32> for PointerState {
    fn event(
        state: &mut Self,
        _: &WlSeat,
        event: wl_seat::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Name { name } = event {
            if let Some(entry) = state.seats.iter_mut().find(|s| s.id == *id) {
                entry.name = Some(name);
            }
        }
    }
}

impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for PointerState {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardManagerV1,
        _: zwp_virtual_keyboard_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, ()> for PointerState {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardV1,
        _: zwp_virtual_keyboard_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, u32> for PointerState {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            if let Some(entry) = state.outputs.iter_mut().find(|o| o.id == *id) {
                entry.name = Some(name);
            }
        }
    }
}

impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for PointerState {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: zwlr_virtual_pointer_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerV1, ()> for PointerState {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerV1,
        _: zwlr_virtual_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn xkb_us_keymap_bytes() -> &'static [u8] {
    static KEYMAP: OnceLock<Vec<u8>> = OnceLock::new();
    KEYMAP
        .get_or_init(|| {
            if let Ok(out) = std::process::Command::new("xkbcli")
                .args(["compile-keymap", "--model", "pc105", "--layout", "us"])
                .output()
            {
                if out.status.success() && !out.stdout.is_empty() {
                    let mut buf = out.stdout;
                    if !buf.ends_with(&[0]) {
                        buf.push(0);
                    }
                    return buf;
                }
            }
            // Compact valid XKB keymap fallback for basic Latin + modifiers + navigation.
            b"xkb_keymap {\n\
xkb_keycodes { minimum = 8; maximum = 255; <ESC> = 9; <AE01> = 10; <AE02> = 11; <AE03> = 12; <AE04> = 13; <AE05> = 14; <AE06> = 15; <AE07> = 16; <AE08> = 17; <AE09> = 18; <AE10> = 19; <AE11> = 20; <AE12> = 21; <BKSP> = 22; <TAB> = 23; <AD01> = 24; <AD02> = 25; <AD03> = 26; <AD04> = 27; <AD05> = 28; <AD06> = 29; <AD07> = 30; <AD08> = 31; <AD09> = 32; <AD10> = 33; <AD11> = 34; <AD12> = 35; <RTRN> = 36; <LCTL> = 37; <AC01> = 38; <AC02> = 39; <AC03> = 40; <AC04> = 41; <AC05> = 42; <AC06> = 43; <AC07> = 44; <AC08> = 45; <AC09> = 46; <AC10> = 47; <AC11> = 48; <TLDE> = 49; <LFSH> = 50; <BKSL> = 51; <AB01> = 52; <AB02> = 53; <AB03> = 54; <AB04> = 55; <AB05> = 56; <AB06> = 57; <AB07> = 58; <AB08> = 59; <AB09> = 60; <AB10> = 61; <RTSH> = 62; <LALT> = 64; <SPCE> = 65; <RCTL> = 105; <RALT> = 108; <UP> = 111; <LEFT> = 113; <RGHT> = 114; <DOWN> = 116; <DELE> = 119; <LWIN> = 133; };\n\
xkb_types { virtual_modifiers Alt; type \"ONE_LEVEL\" { modifiers= none; }; type \"TWO_LEVEL\" { modifiers= Shift; map[Shift]= Level2; }; };\n\
xkb_compatibility { interpret Any+AnyOf(all) { action= SetMods(modifiers=modMapMods,clearLocks); }; };\n\
xkb_symbols { key <ESC> { [ Escape ] }; key <BKSP> { [ BackSpace ] }; key <TAB> { [ Tab ] }; key <RTRN> { [ Return ] }; key <SPCE> { [ space ] }; key <DELE> { [ Delete ] }; key <UP> { [ Up ] }; key <DOWN> { [ Down ] }; key <LEFT> { [ Left ] }; key <RGHT> { [ Right ] }; key <LCTL> { [ Control_L ] }; key <RCTL> { [ Control_R ] }; key <LFSH> { [ Shift_L ] }; key <RTSH> { [ Shift_R ] }; key <LALT> { [ Alt_L ] }; key <RALT> { [ Alt_R ] }; key <LWIN> { [ Super_L ] }; key <AE01> { [ 1, exclam ] }; key <AE02> { [ 2, at ] }; key <AE03> { [ 3, numbersign ] }; key <AE04> { [ 4, dollar ] }; key <AE05> { [ 5, percent ] }; key <AE06> { [ 6, asciicircum ] }; key <AE07> { [ 7, ampersand ] }; key <AE08> { [ 8, asterisk ] }; key <AE09> { [ 9, parenleft ] }; key <AE10> { [ 0, parenright ] }; key <AD01> { [ q, Q ] }; key <AD02> { [ w, W ] }; key <AD03> { [ e, E ] }; key <AD04> { [ r, R ] }; key <AD05> { [ t, T ] }; key <AD06> { [ y, Y ] }; key <AD07> { [ u, U ] }; key <AD08> { [ i, I ] }; key <AD09> { [ o, O ] }; key <AD10> { [ p, P ] }; key <AC01> { [ a, A ] }; key <AC02> { [ s, S ] }; key <AC03> { [ d, D ] }; key <AC04> { [ f, F ] }; key <AC05> { [ g, G ] }; key <AC06> { [ h, H ] }; key <AC07> { [ j, J ] }; key <AC08> { [ k, K ] }; key <AC09> { [ l, L ] }; key <AB01> { [ z, Z ] }; key <AB02> { [ x, X ] }; key <AB03> { [ c, C ] }; key <AB04> { [ v, V ] }; key <AB05> { [ b, B ] }; key <AB06> { [ n, N ] }; key <AB07> { [ m, M ] }; modifier_map Shift { <LFSH>, <RTSH> }; modifier_map Control { <LCTL>, <RCTL> }; modifier_map Mod1 { <LALT>, <RALT> }; modifier_map Mod4 { <LWIN> }; };\n\
};\0".to_vec()
        })
        .as_slice()
}

fn modifier_bit_for_evdev(ev_code: u16) -> u32 {
    match ev_code {
        42 | 54 => 1 << 0,   // Shift
        58 => 1 << 1,        // Lock
        29 | 97 => 1 << 2,   // Control
        56 | 100 => 1 << 3,  // Mod1 (Alt)
        125 | 126 => 1 << 6, // Mod4 (Super)
        _ => 0,
    }
}

/// Returns `true` when the active Wayland compositor advertises an independent `seat-ai`
/// multi-seat global (e.g. Niri multi-seat), enabling zero-mouse-hijack virtual display input.
pub fn has_ai_seat() -> bool {
    let Ok(vp) = WaylandVirtualPointer::connect() else {
        return false;
    };
    vp.has_ai_seat()
}

struct WaylandVirtualPointer {
    conn: Connection,
    queue: EventQueue<PointerState>,
    qh: QueueHandle<PointerState>,
    state: PointerState,
    pointer: Option<ZwlrVirtualPointerV1>,
    virtual_keyboard: Option<ZwpVirtualKeyboardV1>,
    vk_mods_depressed: u32,
    bound_display: Option<String>,
    bound_output_id: Option<u32>,
    bound_ai_seat: bool,
    has_bound_once: bool,
    started: Instant,
}

impl WaylandVirtualPointer {
    fn connect() -> Result<Self> {
        let conn = crate::display::connect_wayland()?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let _reg = conn.display().get_registry(&qh, ());
        let mut state = PointerState::default();
        queue.roundtrip(&mut state).context("枚举 Wayland 指针对象")?;
        queue.roundtrip(&mut state).context("读取 Wayland 输出与 Seat 名称")?;
        if state.manager.is_none() {
            return Err(anyhow!(
                "合成器未提供 zwlr_virtual_pointer_manager_v1"
            ));
        }
        Ok(Self {
            conn,
            queue,
            qh,
            state,
            pointer: None,
            virtual_keyboard: None,
            vk_mods_depressed: 0,
            bound_display: None,
            bound_output_id: None,
            bound_ai_seat: false,
            has_bound_once: false,
            started: Instant::now(),
        })
    }

    /// Non-blocking drain of incoming Wayland events (e.g. `wl_registry::Global` / `GlobalRemove`
    /// when a virtual display such as `DP-2` is torn down and recreated).
    fn drain_events(&mut self) {
        let _ = self.queue.dispatch_pending(&mut self.state);
        if let Some(guard) = self.conn.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: std::os::fd::AsRawFd::as_raw_fd(&guard.connection_fd()),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 0) } > 0 && (pfd.revents & libc::POLLIN) != 0;
            if ready {
                let _ = guard.read();
                let _ = self.queue.dispatch_pending(&mut self.state);
            } else {
                drop(guard);
            }
        }
        // If a newly advertised wl_output hasn't received its Name event yet, roundtrip once.
        if self.state.outputs.iter().any(|o| o.name.is_none()) {
            let _ = self.queue.roundtrip(&mut self.state);
        }
    }

    fn resolve_output_entry(&self, desired_display: Option<&str>) -> Option<(u32, &WlOutput)> {
        match desired_display {
            Some(name) => self
                .state
                .outputs
                .iter()
                .find(|o| o.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)))
                .or_else(|| self.state.outputs.first())
                .map(|o| (o.id, &o.proxy)),
            None => self.state.outputs.first().map(|o| (o.id, &o.proxy)),
        }
    }

    fn has_ai_seat(&self) -> bool {
        self.state
            .seats
            .iter()
            .any(|s| s.name.as_deref() == Some(AI_SEAT_NAME))
    }

    fn select_seat(&self, prefer_ai_seat: bool) -> Option<&WlSeat> {
        if prefer_ai_seat {
            if let Some(ai) = self
                .state
                .seats
                .iter()
                .find(|s| s.name.as_deref() == Some(AI_SEAT_NAME))
            {
                return Some(&ai.proxy);
            }
        }
        self.state
            .seats
            .iter()
            .find(|s| s.name.as_deref() != Some(AI_SEAT_NAME))
            .or_else(|| self.state.seats.first())
            .map(|s| &s.proxy)
    }

    fn ensure_pointer(
        &mut self,
        desired_display: Option<&str>,
        prefer_ai_seat: bool,
    ) -> Result<&ZwlrVirtualPointerV1> {
        self.drain_events();
        if let Some(target) = desired_display {
            let known = self
                .state
                .outputs
                .iter()
                .any(|o| o.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(target)));
            if !known {
                let _ = self.queue.roundtrip(&mut self.state);
                if self.state.outputs.iter().any(|o| o.name.is_none()) {
                    let _ = self.queue.roundtrip(&mut self.state);
                }
            }
        }
        let use_ai = prefer_ai_seat && self.has_ai_seat();
        let resolved_id = self.resolve_output_entry(desired_display).map(|(id, _)| id);
        if !self.has_bound_once
            || self.bound_display.as_deref() != desired_display
            || self.bound_output_id != resolved_id
            || self.bound_ai_seat != use_ai
        {
            let desired_owned = desired_display.map(str::to_string);
            if let Some(prev) = self.pointer.take() {
                prev.destroy();
            }
            let seat = self.select_seat(use_ai);
            let manager = self
                .state
                .manager
                .as_ref()
                .ok_or_else(|| anyhow!("zwlr_virtual_pointer_manager_v1 不可用"))?;
            let target_output = self.resolve_output_entry(desired_display).map(|(_, p)| p);
            let ptr = if self.state.manager_version >= 2 {
                manager.create_virtual_pointer_with_output(seat, target_output, &self.qh, ())
            } else {
                manager.create_virtual_pointer(seat, &self.qh, ())
            };
            self.conn.flush().context("刷新 Wayland 虚拟指针创建")?;
            self.pointer = Some(ptr);
            self.bound_display = desired_owned;
            self.bound_output_id = resolved_id;
            self.bound_ai_seat = use_ai;
            self.has_bound_once = true;
        }
        self.pointer
            .as_ref()
            .ok_or_else(|| anyhow!("Wayland 虚拟指针未初始化"))
    }

    fn ensure_ai_virtual_keyboard(&mut self) -> Result<Option<&ZwpVirtualKeyboardV1>> {
        if self.virtual_keyboard.is_none() {
            let Some(vk_mgr) = self.state.vk_manager.as_ref() else {
                return Ok(None);
            };
            let Some(ai_seat) = self
                .state
                .seats
                .iter()
                .find(|s| s.name.as_deref() == Some(AI_SEAT_NAME))
                .map(|s| &s.proxy)
            else {
                return Ok(None);
            };
            let vk = vk_mgr.create_virtual_keyboard(ai_seat, &self.qh, ());
            let keymap = xkb_us_keymap_bytes();
            let fd = rustix::fs::memfd_create("astmora-xkb-keymap", rustix::fs::MemfdFlags::CLOEXEC)
                .context("创建 XKB keymap memfd 失败")?;
            let mut file = std::fs::File::from(fd);
            file.write_all(keymap).context("写入 XKB keymap 失败")?;
            file.flush().context("刷新 XKB keymap 失败")?;
            vk.keymap(
                wl_keyboard::KeymapFormat::XkbV1 as u32,
                file.as_fd(),
                keymap.len() as u32,
            );
            self.conn.flush().context("发送 Wayland 虚拟键盘 keymap")?;
            self.virtual_keyboard = Some(vk);
            self.vk_mods_depressed = 0;
        }
        Ok(self.virtual_keyboard.as_ref())
    }

    fn send_ai_key(&mut self, ev_code: u16, pressed: bool) -> Result<bool> {
        let t = self.time_ms();
        let mod_bit = modifier_bit_for_evdev(ev_code);
        if mod_bit != 0 {
            if pressed {
                self.vk_mods_depressed |= mod_bit;
            } else {
                self.vk_mods_depressed &= !mod_bit;
            }
        }
        let mods = self.vk_mods_depressed;
        let Some(vk) = self.ensure_ai_virtual_keyboard()? else {
            return Ok(false);
        };
        vk.key(t, u32::from(ev_code), u32::from(pressed));
        if mod_bit != 0 {
            vk.modifiers(mods, 0, 0, 0);
        }
        self.conn.flush().context("发送 Wayland 虚拟键盘事件")?;
        Ok(true)
    }

    fn release_ai_keys(&mut self, keys: &[u16]) {
        if self.virtual_keyboard.is_none() {
            return;
        }
        let t = self.time_ms();
        if let Some(ref vk) = self.virtual_keyboard {
            for &ev_code in keys {
                vk.key(t, u32::from(ev_code), 0);
            }
            if self.vk_mods_depressed != 0 {
                self.vk_mods_depressed = 0;
                vk.modifiers(0, 0, 0, 0);
            }
            let _ = self.conn.flush();
        }
    }

    fn time_ms(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    fn flush(&self) -> Result<()> {
        self.conn.flush().context("发送 Wayland 指针事件")
    }
}

impl Drop for WaylandVirtualPointer {
    fn drop(&mut self) {
        if let Some(vk) = self.virtual_keyboard.take() {
            vk.destroy();
        }
        if let Some(ptr) = self.pointer.take() {
            ptr.destroy();
        }
        if let Some(mgr) = self.state.manager.take() {
            mgr.destroy();
        }
        let _ = self.conn.flush();
    }
}

struct UinputPointers {
    abs: Option<UinputDevice>,
    rel: Option<UinputDevice>,
    last_rel: bool,
}

impl UinputPointers {
    fn open() -> Result<Self> {
        let abs_res = UinputDevice::open_abs_pointer();
        let rel_res = UinputDevice::open_rel_pointer();
        match (abs_res, rel_res) {
            (Err(e), Err(_)) => Err(e),
            (abs, rel) => {
                if let Err(ref e) = abs {
                    eprintln!("[input] 初始化 uinput 绝对指针失败: {e:#}");
                }
                if let Err(ref e) = rel {
                    eprintln!("[input] 初始化 uinput 相对指针失败: {e:#}");
                }
                Ok(Self {
                    abs: abs.ok(),
                    rel: rel.ok(),
                    last_rel: false,
                })
            }
        }
    }

    fn active(&self) -> Option<&UinputDevice> {
        if self.last_rel {
            self.rel.as_ref().or(self.abs.as_ref())
        } else {
            self.abs.as_ref().or(self.rel.as_ref())
        }
    }
}

pub(crate) fn wake_display_via_uinput() {
    let Ok(rel) = UinputDevice::open_rel_pointer() else {
        return;
    };
    let _ = rel.emit(EV_REL, REL_X, 1);
    std::thread::sleep(Duration::from_millis(25));
    let _ = rel.emit(EV_REL, REL_X, -1);
}

enum PointerBackend {
    Wayland(WaylandVirtualPointer),
    Uinput(UinputPointers),
    None,
}

pub struct RemoteInput {
    active_display: Arc<Mutex<Option<String>>>,
    prefer_ai_seat: Arc<AtomicBool>,
    keyboard: Option<UinputDevice>,
    pointer: PointerBackend,
    keys_down: HashSet<u16>,
    ai_keys_down: HashSet<u16>,
    buttons_down: HashSet<MouseButton>,
    last_warn: Option<Instant>,
}

impl RemoteInput {
    pub fn new() -> Self {
        Self::for_display(Arc::new(Mutex::new(None)))
    }

    pub fn for_display(active_display: Arc<Mutex<Option<String>>>) -> Self {
        Self::for_display_with_seat(active_display, Arc::new(AtomicBool::new(false)))
    }

    pub fn for_display_with_seat(
        active_display: Arc<Mutex<Option<String>>>,
        prefer_ai_seat: Arc<AtomicBool>,
    ) -> Self {
        let keyboard = match UinputDevice::open_keyboard() {
            Ok(dev) => Some(dev),
            Err(e) => {
                eprintln!("[input] 初始化 /dev/uinput 虚拟键盘失败（键盘注入不可用）: {e:#}");
                None
            }
        };
        let pointer = match WaylandVirtualPointer::connect() {
            Ok(vp) => PointerBackend::Wayland(vp),
            Err(werr) => match UinputPointers::open() {
                Ok(devs) => {
                    eprintln!("[input] zwlr_virtual_pointer_v1 不可用（{werr:#}），回退 /dev/uinput 指针");
                    PointerBackend::Uinput(devs)
                }
                Err(uerr) => {
                    eprintln!("[input] 初始化 Wayland/uinput 指针均失败（wlr={werr:#}; uinput={uerr:#}）");
                    PointerBackend::None
                }
            },
        };
        Self {
            active_display,
            prefer_ai_seat,
            keyboard,
            pointer,
            keys_down: HashSet::new(),
            ai_keys_down: HashSet::new(),
            buttons_down: HashSet::new(),
            last_warn: None,
        }
    }

    pub fn set_prefer_ai_seat(&self, enabled: bool) {
        self.prefer_ai_seat.store(enabled, Ordering::Relaxed);
    }

    pub fn supports_ai_seat(&self) -> bool {
        matches!(&self.pointer, PointerBackend::Wayland(vp) if vp.has_ai_seat())
    }

    fn warn_throttled(&mut self, msg: &str) {
        if self
            .last_warn
            .is_none_or(|prev| prev.elapsed() >= Duration::from_secs(5))
        {
            eprintln!("[input] {msg}");
            self.last_warn = Some(Instant::now());
        }
    }

    pub fn apply(&mut self, event: InputEvent) -> Result<bool> {
        let desired_display = self.active_display.lock().ok().and_then(|g| g.clone());
        let use_ai_seat = self.prefer_ai_seat.load(Ordering::Relaxed);
        match event {
            InputEvent::Key { scan_code, pressed } => {
                let Some(ev_code) = set1_to_evdev(scan_code) else {
                    return Ok(false);
                };
                if use_ai_seat {
                    if let PointerBackend::Wayland(ref mut vp) = self.pointer {
                        if vp.has_ai_seat() {
                            if pressed {
                                if self.ai_keys_down.contains(&ev_code) {
                                    return Ok(true);
                                }
                                if vp.send_ai_key(ev_code, true)? {
                                    self.ai_keys_down.insert(ev_code);
                                    return Ok(true);
                                }
                            } else if self.ai_keys_down.remove(&ev_code) {
                                let _ = vp.send_ai_key(ev_code, false)?;
                                return Ok(true);
                            } else {
                                return Ok(true);
                            }
                        }
                    }
                }
                let Some(ref kb) = self.keyboard else {
                    self.warn_throttled("虚拟键盘未就绪，忽略按键");
                    return Ok(false);
                };
                if pressed {
                    let is_repeat = self.keys_down.contains(&ev_code);
                    if is_repeat {
                        return Ok(true);
                    }
                    kb.emit(EV_KEY, ev_code, 1)?;
                    self.keys_down.insert(ev_code);
                    Ok(true)
                } else if self.keys_down.remove(&ev_code) {
                    kb.emit(EV_KEY, ev_code, 0)?;
                    Ok(true)
                } else {
                    Ok(true)
                }
            }
            InputEvent::Pointer { x, y } => match &mut self.pointer {
                PointerBackend::Wayland(vp) => {
                    let t = vp.time_ms();
                    let ptr = vp.ensure_pointer(desired_display.as_deref(), use_ai_seat)?;
                    ptr.motion_absolute(t, u32::from(x), u32::from(y), 65535, 65535);
                    ptr.frame();
                    vp.flush()?;
                    Ok(true)
                }
                PointerBackend::Uinput(devs) => {
                    devs.last_rel = false;
                    if let Some(dev) = devs.abs.as_ref() {
                        dev.emit_pair(EV_ABS, ABS_X, i32::from(x), ABS_Y, i32::from(y))?;
                        Ok(true)
                    } else {
                        Ok(false)
                    }
                }
                PointerBackend::None => {
                    self.warn_throttled("虚拟指针未就绪，忽略绝对移动");
                    Ok(false)
                }
            },
            InputEvent::RelativePointer { dx, dy } => match &mut self.pointer {
                PointerBackend::Wayland(vp) => {
                    let t = vp.time_ms();
                    let ptr = vp.ensure_pointer(desired_display.as_deref(), use_ai_seat)?;
                    ptr.motion(t, f64::from(dx), f64::from(dy));
                    ptr.frame();
                    vp.flush()?;
                    Ok(true)
                }
                PointerBackend::Uinput(devs) => {
                    devs.last_rel = true;
                    let Some(dev) = devs.rel.as_ref() else {
                        return Ok(false);
                    };
                    if dx != 0 && dy != 0 {
                        dev.emit_pair(EV_REL, REL_X, dx, REL_Y, dy)?;
                    } else if dx != 0 {
                        dev.emit(EV_REL, REL_X, dx)?;
                    } else if dy != 0 {
                        dev.emit(EV_REL, REL_Y, dy)?;
                    }
                    Ok(true)
                }
                PointerBackend::None => {
                    self.warn_throttled("虚拟指针未就绪，忽略相对移动");
                    Ok(false)
                }
            },
            InputEvent::Button { button, pressed } => {
                let code = mouse_button_to_evdev(button);
                if pressed {
                    if self.buttons_down.contains(&button) {
                        return Ok(true);
                    }
                } else if !self.buttons_down.contains(&button) {
                    return Ok(true);
                }
                let ok = match &mut self.pointer {
                    PointerBackend::Wayland(vp) => {
                        let t = vp.time_ms();
                        let ptr = vp.ensure_pointer(desired_display.as_deref(), use_ai_seat)?;
                        ptr.button(
                            t,
                            u32::from(code),
                            if pressed {
                                wl_pointer::ButtonState::Pressed
                            } else {
                                wl_pointer::ButtonState::Released
                            },
                        );
                        ptr.frame();
                        vp.flush()?;
                        true
                    }
                    PointerBackend::Uinput(devs) => {
                        if let Some(dev) = devs.active() {
                            dev.emit(EV_KEY, code, i32::from(pressed))?;
                            true
                        } else {
                            false
                        }
                    }
                    PointerBackend::None => {
                        self.warn_throttled("虚拟指针未就绪，忽略鼠标按键");
                        false
                    }
                };
                if ok {
                    if pressed {
                        self.buttons_down.insert(button);
                    } else {
                        self.buttons_down.remove(&button);
                    }
                }
                Ok(ok)
            }
            InputEvent::Wheel { delta } => {
                if delta == 0 {
                    return Ok(true);
                }
                match &mut self.pointer {
                    PointerBackend::Wayland(vp) => {
                        let t = vp.time_ms();
                        let ptr = vp.ensure_pointer(desired_display.as_deref(), use_ai_seat)?;
                        let steps = -f64::from(delta) / 120.0;
                        let discrete = {
                            let d = (-i32::from(delta)) / 120;
                            if d != 0 {
                                d
                            } else {
                                -i32::from(delta).signum()
                            }
                        };
                        ptr.axis_source(wl_pointer::AxisSource::Wheel);
                        ptr.axis_discrete(t, wl_pointer::Axis::VerticalScroll, steps * 15.0, discrete);
                        ptr.frame();
                        vp.flush()?;
                        Ok(true)
                    }
                    PointerBackend::Uinput(devs) => {
                        let clicks = {
                            let d = i32::from(delta) / 120;
                            if d != 0 {
                                d
                            } else {
                                i32::from(delta).signum()
                            }
                        };
                        if let Some(dev) = devs.active() {
                            dev.emit(EV_REL, REL_WHEEL, clicks)?;
                            Ok(true)
                        } else {
                            Ok(false)
                        }
                    }
                    PointerBackend::None => {
                        self.warn_throttled("虚拟指针未就绪，忽略滚轮");
                        Ok(false)
                    }
                }
            }
            InputEvent::Reset => {
                self.release_all();
                Ok(true)
            }
        }
    }

    fn release_all(&mut self) {
        if let Some(ref kb) = self.keyboard {
            for code in self.keys_down.drain() {
                let _ = kb.emit(EV_KEY, code, 0);
            }
        } else {
            self.keys_down.clear();
        }
        let ai_keys: Vec<u16> = self.ai_keys_down.drain().collect();
        if !ai_keys.is_empty() {
            if let PointerBackend::Wayland(ref mut vp) = self.pointer {
                vp.release_ai_keys(&ai_keys);
            }
        }
        let buttons: Vec<MouseButton> = self.buttons_down.drain().collect();
        if !buttons.is_empty() {
            let desired_display = self.active_display.lock().ok().and_then(|g| g.clone());
            let use_ai_seat = self.prefer_ai_seat.load(Ordering::Relaxed);
            match &mut self.pointer {
                PointerBackend::Wayland(vp) => {
                    let t = vp.time_ms();
                    if let Ok(ptr) = vp.ensure_pointer(desired_display.as_deref(), use_ai_seat) {
                        for btn in buttons {
                            ptr.button(
                                t,
                                u32::from(mouse_button_to_evdev(btn)),
                                wl_pointer::ButtonState::Released,
                            );
                        }
                        ptr.frame();
                        let _ = vp.flush();
                    }
                }
                PointerBackend::Uinput(devs) => {
                    for btn in buttons {
                        let code = mouse_button_to_evdev(btn);
                        if let Some(dev) = devs.abs.as_ref() {
                            let _ = dev.emit(EV_KEY, code, 0);
                        }
                        if let Some(dev) = devs.rel.as_ref() {
                            let _ = dev.emit(EV_KEY, code, 0);
                        }
                    }
                }
                PointerBackend::None => {}
            }
        }
    }
}

impl Default for RemoteInput {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for RemoteInput {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set1_scancodes_map_to_evdev_keycodes() {
        assert_eq!(set1_to_evdev(0x0001), Some(1)); // KEY_ESC
        assert_eq!(set1_to_evdev(0x0011), Some(17)); // KEY_W
        assert_eq!(set1_to_evdev(0x001e), Some(30)); // KEY_A
        assert_eq!(set1_to_evdev(0x001c), Some(28)); // KEY_ENTER
        assert_eq!(set1_to_evdev(0x0057), Some(87)); // KEY_F11
        assert_eq!(set1_to_evdev(0x0058), Some(88)); // KEY_F12
        assert_eq!(set1_to_evdev(0xe048), Some(103)); // KEY_UP
        assert_eq!(set1_to_evdev(0xe04b), Some(105)); // KEY_LEFT
        assert_eq!(set1_to_evdev(0xe04d), Some(106)); // KEY_RIGHT
        assert_eq!(set1_to_evdev(0xe050), Some(108)); // KEY_DOWN
        assert_eq!(set1_to_evdev(0xe01d), Some(97)); // KEY_RIGHTCTRL
        assert_eq!(set1_to_evdev(0xe05b), Some(125)); // KEY_LEFTMETA
        assert_eq!(set1_to_evdev(0x0000), None);
        assert_eq!(set1_to_evdev(0x0054), None);
    }

    fn ascii_to_set1(ch: char) -> Option<(bool, u16)> {
        match ch {
            'a'..='z' => {
                let code = match ch {
                    'q' => 0x10, 'w' => 0x11, 'e' => 0x12, 'r' => 0x13, 't' => 0x14,
                    'y' => 0x15, 'u' => 0x16, 'i' => 0x17, 'o' => 0x18, 'p' => 0x19,
                    'a' => 0x1E, 's' => 0x1F, 'd' => 0x20, 'f' => 0x21, 'g' => 0x22,
                    'h' => 0x23, 'j' => 0x24, 'k' => 0x25, 'l' => 0x26,
                    'z' => 0x2C, 'x' => 0x2D, 'c' => 0x2E, 'v' => 0x2F, 'b' => 0x30,
                    'n' => 0x31, 'm' => 0x32,
                    _ => return None,
                };
                Some((false, code))
            }
            'A'..='Z' => ascii_to_set1(ch.to_ascii_lowercase()).map(|(_, c)| (true, c)),
            '1'..='9' => Some((false, 0x02 + (ch as u16 - '1' as u16))),
            '0' => Some((false, 0x0B)),
            ' ' => Some((false, 0x39)),
            '_' => Some((true, 0x0C)),
            '-' => Some((false, 0x0C)),
            _ => None,
        }
    }

    #[test]
    fn live_multiseat_ai_seat_pointer_and_keyboard_injection() {
        if std::env::var_os("ASTMORA_TEST_LIVE_AI_SEAT").is_none() {
            return;
        }
        assert!(has_ai_seat(), "expected live Wayland compositor to advertise seat-ai");
        let target_display = std::env::var("ASTMORA_TEST_AI_DISPLAY").ok();
        let x: u16 = std::env::var("ASTMORA_TEST_AI_X")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(32768);
        let y: u16 = std::env::var("ASTMORA_TEST_AI_Y")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(32768);
        let text = std::env::var("ASTMORA_TEST_AI_TEXT").unwrap_or_else(|_| "A".to_string());
        let mut ri = RemoteInput::for_display_with_seat(
            Arc::new(Mutex::new(target_display)),
            Arc::new(AtomicBool::new(true)),
        );
        assert!(ri.supports_ai_seat(), "RemoteInput should detect seat-ai");
        assert!(ri.apply(InputEvent::Pointer { x, y }).unwrap());
        std::thread::sleep(Duration::from_millis(60));
        assert!(ri
            .apply(InputEvent::Button {
                button: MouseButton::Left,
                pressed: true
            })
            .unwrap());
        std::thread::sleep(Duration::from_millis(40));
        assert!(ri
            .apply(InputEvent::Button {
                button: MouseButton::Left,
                pressed: false
            })
            .unwrap());
        std::thread::sleep(Duration::from_millis(120));
        // Inject text via zwp_virtual_keyboard_v1 on seat-ai (zero uinput!)
        if std::env::var_os("ASTMORA_TEST_AI_PASTE").is_some() {
            // Ctrl (0x001D) + V (0x002F) on seat-ai
            assert!(ri.apply(InputEvent::Key { scan_code: 0x001D, pressed: true }).unwrap());
            std::thread::sleep(Duration::from_millis(20));
            assert!(ri.apply(InputEvent::Key { scan_code: 0x002F, pressed: true }).unwrap());
            std::thread::sleep(Duration::from_millis(25));
            assert!(ri.apply(InputEvent::Key { scan_code: 0x002F, pressed: false }).unwrap());
            std::thread::sleep(Duration::from_millis(20));
            assert!(ri.apply(InputEvent::Key { scan_code: 0x001D, pressed: false }).unwrap());
        } else {
            for ch in text.chars() {
                let (shift, sc) = ascii_to_set1(ch).unwrap_or_else(|| panic!("unsupported test char: {ch}"));
                if shift {
                    assert!(ri.apply(InputEvent::Key { scan_code: 0x002A, pressed: true }).unwrap());
                    std::thread::sleep(Duration::from_millis(15));
                }
                assert!(ri.apply(InputEvent::Key { scan_code: sc, pressed: true }).unwrap());
                std::thread::sleep(Duration::from_millis(20));
                assert!(ri.apply(InputEvent::Key { scan_code: sc, pressed: false }).unwrap());
                std::thread::sleep(Duration::from_millis(15));
                if shift {
                    assert!(ri.apply(InputEvent::Key { scan_code: 0x002A, pressed: false }).unwrap());
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(120));
        assert!(ri.apply(InputEvent::Reset).unwrap());
    }
}
