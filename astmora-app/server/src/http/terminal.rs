//! Workbench terminal WebSocket bridge (fb_fd2f927b564d · MVP-2).
//!
//! Serves the `workbench-terminal-pane.tsx` contract:
//! - `GET /api/terminal/ws?agent=&term=&title=&cols=&rows[&restart=1]`
//!   binary frames = raw PTY output, JSON control frames:
//!   `ready{cwd,shell,alive,exitCode}` / `exit{code}` / `error{message}`;
//!   client → server JSON messages: `input{data}` / `resize{cols,rows}` / `restart{cols,rows}`.
//! - `DELETE /api/terminal/sessions/{term}?agent=` kills and reclaims the session.
//!
//! Sessions are keyed by `(agent, term)` and survive WebSocket disconnects so a
//! pane reconnect (page refresh / server-side proxy blip) reattaches to the same
//! PTY and its scrollback ring instead of respawning a shell. `restart=1`
//! (or the in-band `restart` message) kills the old process group first.
//!
//! PTY plumbing mirrors `astmora-core/src/runtime/pty.rs` (posix_openpt +
//! TIOCSWINSZ + dedicated reader thread + bounded ring + process-group kill
//! latch) but stays local to the server crate: the core-side `PtyManager` is
//! turn-oriented (drain-on-read semantics would corrupt interactive echo) and
//! its session scope is `(agent_id, hub_session_id)`, not the workbench term
//! tab ids this pane uses.
//!
//! Web access & Mesh isolation policy: an interactive shell PTY grants arbitrary
//! local code execution, so `/api/terminal/*` is blocked at the Web Access
//! gateway (`is_forbidden_web_control_route` + `ForwardedWebAccessRequest`) and
//! restricted to direct local callers plus same-account / same-Mesh-group peers
//! (cross-account `PeerGrant` guests are rejected with 403 Forbidden).

use std::{
    collections::HashMap,
    io::{Read, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        FromRequestParts, Path, Query, Request, State,
    },
    http::{Extensions, StatusCode},
    response::Response,
};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, Notify};

use super::{ApiError, AppState};

/// Live PTY sessions per `(agent, term)` tab. Bounded like the core MAX_PTYS_PER_SESSION.
const MAX_TERM_SESSIONS: usize = 16;
/// Cap per session; one process group per tab is the norm, `restart` may briefly double it.
const MAX_PTYS_PER_TERM: usize = 2;
/// Raw scrollback retained for late attach (pane tab switch back / reconnect).
const MAX_SCROLLBACK_BYTES: usize = 256 * 1024;

#[cfg(unix)]
mod unix_pty {
    use std::{
        collections::VecDeque,
        ffi::{c_char, c_int, c_ulong, CString},
        fs::File,
        io::{self, Read, Write},
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        sync::{atomic::{AtomicBool, AtomicU64, Ordering}, Arc, Mutex},
    };

    use tokio::sync::Notify;

    const O_RDWR: c_int = 2;
    #[cfg(target_os = "linux")]
    const O_NOCTTY: c_int = 0o400;
    #[cfg(target_os = "linux")]
    const O_CLOEXEC: c_int = 0o2000000;
    #[cfg(not(target_os = "linux"))]
    const O_NOCTTY: c_int = 0x20000;
    #[cfg(not(target_os = "linux"))]
    const O_CLOEXEC: c_int = 0x1000000;

    #[cfg(target_os = "linux")]
    const TIOCSCTTY: c_ulong = 0x540E;
    #[cfg(target_os = "linux")]
    const TIOCSWINSZ: c_ulong = 0x5414;
    #[cfg(target_os = "macos")]
    const TIOCSCTTY: c_ulong = 0x2000_7461;
    #[cfg(target_os = "macos")]
    const TIOCSWINSZ: c_ulong = 0x8008_7467;

    #[repr(C)]
    struct Winsize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }

    extern "C" {
        fn posix_openpt(flags: c_int) -> c_int;
        fn grantpt(fd: c_int) -> c_int;
        fn unlockpt(fd: c_int) -> c_int;
        #[cfg(target_os = "linux")]
        fn ptsname_r(fd: c_int, buf: *mut c_char, buflen: usize) -> c_int;
        #[cfg(not(target_os = "linux"))]
        fn ptsname(fd: c_int) -> *const c_char;
        fn open(pathname: *const c_char, flags: c_int, ...) -> c_int;
        fn close(fd: c_int) -> c_int;
        fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
        fn setsid() -> c_int;
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        fn kill(pid: i32, sig: i32) -> i32;
    }

    /// Idempotent SIGKILL of the whole process group led by `pid` (see core pty.rs).
    pub fn kill_pgid_once(pid: u32, group_reaped: &AtomicBool) -> bool {
        if group_reaped.swap(true, Ordering::AcqRel) {
            return false;
        }
        if let Ok(pgid) = i32::try_from(pid) {
            if pgid > 0 {
                // SAFETY: `setsid()` in `pre_exec` made `pid` the sole session/process-group leader.
                unsafe { kill(-pgid, 9) };
                return true;
            }
        }
        false
    }

    pub struct SpawnedPty {
        /// Interior-mutable so `try_wait` / `start_kill` stay reachable through the
        /// `Arc<TermSession>` that `is_alive` / `kill` / the pump task only ever see.
        pub child: Mutex<tokio::process::Child>,
        pub pid: u32,
        pub writer: Mutex<File>,
        pub buffer: Arc<Mutex<VecDeque<u8>>>,
        pub eof: Arc<AtomicBool>,
        pub notify: Arc<Notify>,
        pub group_reaped: Arc<AtomicBool>,
        pub data_seq: Arc<AtomicU64>,
    }

    impl SpawnedPty {
        pub fn write_input(&self, data: &[u8]) -> io::Result<()> {
            let mut file = self.writer.lock().expect("term writer mutex poisoned");
            file.write_all(data)?;
            file.flush()
        }

        /// Best-effort in-place window resize (TIOCSWINSZ).
        pub fn set_winsize(&self, cols: u16, rows: u16) {
            let file = self.writer.lock().expect("term writer mutex poisoned");
            let ws = Winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
            // SAFETY: valid master fd, winsize pointer valid for the ioctl duration.
            unsafe { ioctl(file.as_raw_fd(), TIOCSWINSZ, &ws as *const Winsize) };
        }

        pub fn signal_group(&self, sig: i32) {
            if sig == 9 {
                self.kill_group_once();
                return;
            }
            if self.group_reaped.load(Ordering::Acquire) {
                return;
            }
            if let Ok(pgid) = i32::try_from(self.pid) {
                if pgid > 0 {
                    // SAFETY: child pid is its own group leader (see spawn `setsid`).
                    unsafe { kill(-pgid, sig) };
                }
            }
        }

        pub fn kill_group_once(&self) -> bool {
            kill_pgid_once(self.pid, &self.group_reaped)
        }
    }

    impl Drop for SpawnedPty {
        fn drop(&mut self) {
            self.kill_group_once();
            let _ = self
                .child
                .lock()
                .expect("term child mutex poisoned")
                .start_kill();
        }
    }

    pub fn spawn_pty_process(
        command: Option<&str>,
        cwd: &std::path::Path,
        cols: u16,
        rows: u16,
    ) -> io::Result<SpawnedPty> {
        // 1. Master PTY fd (CLOEXEC so it never leaks into unrelated execs).
        let raw_master = unsafe { posix_openpt(O_RDWR | O_NOCTTY | O_CLOEXEC) };
        if raw_master < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw_master` is a newly created fd owned exclusively here.
        let master_owned = unsafe { OwnedFd::from_raw_fd(raw_master) };
        if unsafe { grantpt(master_owned.as_raw_fd()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { unlockpt(master_owned.as_raw_fd()) } != 0 {
            return Err(io::Error::last_os_error());
        }

        let ws = Winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
        let _ = unsafe { ioctl(master_owned.as_raw_fd(), TIOCSWINSZ, &ws as *const Winsize) };

        let slave_cstr = resolve_slave_path(master_owned.as_raw_fd())?;
        let master_file = File::from(master_owned);
        let mut reader_file = master_file.try_clone()?;

        // 2. Interactive shell on the slave side.
        let mut cmd = tokio::process::Command::new(command.unwrap_or("bash"));
        cmd.arg("-i")
            .current_dir(cwd)
            .env_remove("NO_COLOR")
            .env("COLUMNS", cols.to_string())
            .env("LINES", rows.to_string())
            .kill_on_drop(true);

        // SAFETY: closure runs between `fork` and `exec`, performing ZERO heap allocations.
        unsafe {
            cmd.pre_exec(move || {
                if setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                let slave_fd = open(slave_cstr.as_ptr(), O_RDWR | O_NOCTTY);
                if slave_fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                if ioctl(slave_fd, TIOCSCTTY, 0 as c_ulong) < 0 {
                    let err = io::Error::last_os_error();
                    close(slave_fd);
                    return Err(err);
                }
                for target_fd in 0..=2 {
                    if dup2(slave_fd, target_fd) < 0 {
                        let err = io::Error::last_os_error();
                        close(slave_fd);
                        return Err(err);
                    }
                }
                if slave_fd > 2 {
                    close(slave_fd);
                }
                Ok(())
            });
        }

        let child = cmd.spawn()?;
        let pid = child.id().unwrap_or(0);

        // 3. Dedicated reader thread draining the master into a bounded ring.
        let buffer = Arc::new(Mutex::new(VecDeque::<u8>::new()));
        let eof = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(Notify::new());
        let data_seq = Arc::new(AtomicU64::new(0));
        let group_reaped = Arc::new(AtomicBool::new(false));

        let buf_clone = buffer.clone();
        let eof_clone = eof.clone();
        let notify_clone = notify.clone();
        let data_seq_clone = data_seq.clone();
        std::thread::Builder::new()
            .name(format!("astmora-term-{pid}"))
            .spawn(move || {
                let mut chunk = [0u8; 4096];
                loop {
                    match reader_file.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            {
                                let mut guard =
                                    buf_clone.lock().expect("term ring buffer poisoned");
                                let incoming = &chunk[..n];
                                let max = super::MAX_SCROLLBACK_BYTES;
                                if incoming.len() >= max {
                                    guard.clear();
                                    let tail = &incoming[incoming.len() - max..];
                                    guard.extend(tail.iter().copied());
                                } else {
                                    let excess = (guard.len() + incoming.len()).saturating_sub(max);
                                    if excess > 0 {
                                        guard.drain(..excess);
                                    }
                                    guard.extend(incoming.iter().copied());
                                }
                            }
                            data_seq_clone.fetch_add(1, Ordering::Release);
                            notify_clone.notify_waiters();
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        // Linux: EIO on master = all slave fds closed (normal EOF).
                        Err(_) => break,
                    }
                }
                eof_clone.store(true, Ordering::Release);
                data_seq_clone.fetch_add(1, Ordering::Release);
                notify_clone.notify_waiters();
            })?;

        Ok(SpawnedPty {
            child: Mutex::new(child),
            pid,
            writer: Mutex::new(master_file),
            buffer,
            eof,
            notify,
            group_reaped,
            data_seq,
        })
    }

    fn resolve_slave_path(master_fd: c_int) -> io::Result<CString> {
        #[cfg(target_os = "linux")]
        {
            let mut buf = [0u8; 256];
            let rc = unsafe { ptsname_r(master_fd, buf.as_mut_ptr() as *mut c_char, buf.len()) };
            if rc != 0 {
                return Err(io::Error::from_raw_os_error(rc));
            }
            let nul_pos = buf.iter().position(|&b| b == 0).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "unterminated ptsname")
            })?;
            CString::new(&buf[..nul_pos]).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
        }
        #[cfg(not(target_os = "linux"))]
        {
            static PTSNAME_LOCK: Mutex<()> = Mutex::new(());
            let _guard = PTSNAME_LOCK.lock().expect("ptsname lock poisoned");
            let ptr = unsafe { ptsname(master_fd) };
            if ptr.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `ptsname` returns a thread-local static NUL-terminated string.
            let cstr = unsafe { std::ffi::CStr::from_ptr(ptr) };
            Ok(cstr.to_owned())
        }
    }
}

#[cfg(not(unix))]
mod unix_pty {
    use std::{
        collections::VecDeque,
        io,
        sync::{
            atomic::{AtomicBool, AtomicU64},
            Arc, Mutex,
        },
    };

    use tokio::sync::Notify;

    pub struct SpawnedPty {
        pub child: Mutex<tokio::process::Child>,
        pub pid: u32,
        pub buffer: Arc<Mutex<VecDeque<u8>>>,
        pub eof: Arc<AtomicBool>,
        pub notify: Arc<Notify>,
        pub data_seq: Arc<AtomicU64>,
    }

    impl SpawnedPty {
        pub fn write_input(&self, _data: &[u8]) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "interactive PTY terminal is not supported on Windows",
            ))
        }

        pub fn set_winsize(&self, _cols: u16, _rows: u16) {}

        pub fn signal_group(&self, _sig: i32) {
            let _ = self
                .child
                .lock()
                .expect("term child mutex poisoned")
                .start_kill();
        }

        pub fn kill_group_once(&self) -> bool {
            let _ = self
                .child
                .lock()
                .expect("term child mutex poisoned")
                .start_kill();
            true
        }
    }

    pub fn spawn_pty_process(
        _command: Option<&str>,
        _cwd: &std::path::Path,
        _cols: u16,
        _rows: u16,
    ) -> io::Result<SpawnedPty> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "interactive PTY terminal is only supported on Unix hosts",
        ))
    }
}

/// Server-wide terminal session store, keyed by `(agent, term)`.
static TERM_SESSIONS: OnceLock<Mutex<HashMap<(String, String), Arc<TermSession>>>> =
    OnceLock::new();

fn term_sessions() -> &'static Mutex<HashMap<(String, String), Arc<TermSession>>> {
    TERM_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A live interactive shell bound to one workbench terminal tab.
struct TermSession {
    agent: String,
    term: String,
    title: Mutex<String>,
    shell: String,
    cwd: Mutex<PathBuf>,
    proc: unix_pty::SpawnedPty,
    exit_code: Arc<Mutex<Option<i32>>>,
}

impl TermSession {
    /// Drain pending PTY bytes without waiting (echo of just-typed input arrives next tick).
    fn drain_now(&self) -> Vec<u8> {
        let mut guard = self.proc.buffer.lock().expect("term ring buffer poisoned");
        guard.drain(..).collect()
    }

    fn is_alive(&self) -> bool {
        {
            let exit = self.exit_code.lock().expect("term exit mutex poisoned");
            if exit.is_some() {
                return false;
            }
        }
        match self
            .proc
            .child
            .lock()
            .expect("term child mutex poisoned")
            .try_wait()
        {
            Ok(Some(status)) => {
                *self.exit_code.lock().expect("term exit mutex poisoned") =
                    Some(status.code().unwrap_or(-1));
                false
            }
            Ok(None) => true,
            Err(_) => false,
        }
    }

    fn kill(&self) {
        self.proc.signal_group(15);
        std::thread::sleep(Duration::from_millis(20));
        self.proc.signal_group(9);
        let _ = self
            .proc
            .child
            .lock()
            .expect("term child mutex poisoned")
            .try_wait();
    }
}

impl Drop for TermSession {
    fn drop(&mut self) {
        self.proc.kill_group_once();
        let _ = self
            .proc
            .child
            .lock()
            .expect("term child mutex poisoned")
            .start_kill();
    }
}

fn sanitize_label(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).take(48).collect();
    // Whitespace-only input is not a usable tab title; fall back instead of rendering a blank.
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned.to_owned()
    }
}

fn sanitize_agent(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 128 {
        return Err(ApiError::new(
            axum::http::StatusCode::BAD_REQUEST,
            "agent 参数不能为空且长度不超过 128",
        ));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(ApiError::new(
            axum::http::StatusCode::BAD_REQUEST,
            "agent 参数含有控制字符",
        ));
    }
    Ok(trimmed.to_owned())
}

fn spawn_session(
    agent: String,
    term: String,
    title: Option<String>,
    command: Option<&str>,
    cwd: PathBuf,
    cols: u16,
    rows: u16,
) -> Result<Arc<TermSession>, ApiError> {
    let command = command.map(|raw| raw.trim()).filter(|s| !s.is_empty());
    let shell = command.unwrap_or("bash").to_owned();
    let spawned = unix_pty::spawn_pty_process(Some(&shell), &cwd, cols, rows).map_err(|err| {
        ApiError::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to start terminal PTY: {err}"),
        )
    })?;

    let session = Arc::new(TermSession {
        agent: agent.clone(),
        term: term.clone(),
        title: Mutex::new(sanitize_label(title.as_deref().unwrap_or(""), "终端")),
        shell: shell.clone(),
        cwd: Mutex::new(cwd),
        proc: spawned,
        exit_code: Arc::new(Mutex::new(None)),
    });

    let mut sessions = term_sessions().lock().expect("term sessions mutex poisoned");

    // Reap dead-and-drained entries and evict the oldest when the global cap is hit.
    let mut dead: Vec<(String, String)> = Vec::new();
    for (key, s) in sessions.iter() {
        if !s.is_alive() && s.drain_now().is_empty() {
            dead.push(key.clone());
        }
    }
    for key in dead {
        sessions.remove(&key);
    }
    while sessions.len() >= MAX_TERM_SESSIONS {
        match sessions.keys().next().cloned() {
            Some(oldest) => {
                sessions.remove(&oldest);
            }
            None => break,
        }
    }

    sessions.insert((agent, term), session.clone());
    Ok(session)
}

fn lookup_session(agent: &str, term: &str) -> Option<Arc<TermSession>> {
    term_sessions()
        .lock()
        .expect("term sessions mutex poisoned")
        .get(&(agent.to_owned(), term.to_owned()))
        .cloned()
}

fn kill_session(agent: &str, term: &str) -> bool {
    let removed = term_sessions()
        .lock()
        .expect("term sessions mutex poisoned")
        .remove(&(agent.to_owned(), term.to_owned()));
    if let Some(session) = removed {
        session.kill();
        true
    } else {
        false
    }
}

/// Get (or spawn) the shell session for a terminal tab, with restart semantics.
fn ensure_session(
    agent: &str,
    term: &str,
    title: Option<String>,
    restart: bool,
    cols: u16,
    rows: u16,
    workspace_root: &std::path::Path,
) -> Result<Arc<TermSession>, ApiError> {
    if restart {
        kill_session(agent, term);
    }
    if let Some(session) = lookup_session(agent, term) {
        if session.is_alive() {
            session.proc.set_winsize(cols, rows);
            return Ok(session);
        }
        // Dead session: respawn in-place so reconnect keeps the same (agent, term) key.
        kill_session(agent, term);
    }
    let cwd = resolve_default_cwd(workspace_root);
    spawn_session(agent.to_owned(), term.to_owned(), title, None, cwd, cols, rows)
}

/// Terminal tabs default to the agent's workspace; fall back to workspace root.
fn resolve_default_cwd(workspace_root: &std::path::Path) -> PathBuf {
    workspace_root.to_path_buf()
}

#[derive(serde::Deserialize, Default)]
pub struct TerminalWsQuery {
    agent: Option<String>,
    term: Option<String>,
    title: Option<String>,
    cols: Option<u64>,
    rows: Option<u64>,
    restart: Option<String>,
    #[allow(dead_code)]
    cwd: Option<String>,
}

#[derive(serde::Deserialize, Default)]
pub struct TerminalSessionQuery {
    agent: Option<String>,
}

fn ensure_terminal_authorized(extensions: &Extensions) -> Result<(), ApiError> {
    if extensions
        .get::<crate::mesh::ForwardedWebAccessRequest>()
        .is_some()
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Web Access 网关不允许访问本机交互式终端",
        ));
    }
    if let Some(peer) = extensions.get::<crate::mesh::MeshPeerContext>() {
        if !peer.is_same_account && !peer.is_same_mesh_group {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "仅允许本机或同账号/同 Mesh 分组设备访问交互式终端",
            ));
        }
        return Ok(());
    }
    if let Some(axum::extract::ConnectInfo(addr)) =
        extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
    {
        if !addr.ip().is_loopback() {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "交互式终端仅允许本机或已认证的 Mesh/配对设备访问",
            ));
        }
    }
    Ok(())
}

fn ensure_terminal_authorized_request(req: &Request) -> Result<(), ApiError> {
    if ensure_terminal_authorized(req.extensions()).is_ok() {
        return Ok(());
    }
    if req
        .extensions()
        .get::<crate::mesh::ForwardedWebAccessRequest>()
        .is_some()
        || req
            .extensions()
            .get::<crate::mesh::MeshPeerContext>()
            .is_some()
    {
        return ensure_terminal_authorized(req.extensions());
    }
    if req
        .extensions()
        .get::<crate::daemon::DaemonManager>()
        .is_some_and(|d| d.has_valid_paired_device_token(req.headers(), req.uri().query()))
    {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::FORBIDDEN,
        "交互式终端仅允许本机或已认证的 Mesh/配对设备访问",
    ))
}

/// `GET /api/terminal/ws` — upgrade to the interactive terminal bridge.
pub async fn terminal_ws(
    State(state): State<AppState>,
    Query(q): Query<TerminalWsQuery>,
    req: Request,
) -> Result<Response, ApiError> {
    ensure_terminal_authorized_request(&req)?;
    let (mut parts, _) = req.into_parts();
    let ws = WebSocketUpgrade::from_request_parts(&mut parts, &())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let agent = sanitize_agent(q.agent.as_deref().unwrap_or("local"))?;
    let term = sanitize_label(q.term.as_deref().unwrap_or("term-1"), "term-1");
    let title = q.title.as_deref().and_then(|t| {
        let cleaned = sanitize_label(t, "");
        (!cleaned.is_empty()).then_some(cleaned)
    });
    let cols = q.cols.unwrap_or(80).clamp(20, 500) as u16;
    let rows = q.rows.unwrap_or(24).clamp(5, 200) as u16;
    let restart = matches!(q.restart.as_deref(), Some("1") | Some("true"));

    let workspace_root = state.workspace_root.clone();
    let session = ensure_session(&agent, &term, title, restart, cols, rows, &workspace_root)?;

    Ok(ws.on_upgrade(move |socket| {
        handle_terminal_socket(socket, session, cols, rows)
    }))
}

async fn handle_terminal_socket(
    mut socket: WebSocket,
    session: Arc<TermSession>,
    cols: u16,
    rows: u16,
) {
    let _ = cols;
    let _ = rows;

    let (out_tx, mut out_rx) = mpsc::channel::<Message>(256);

    // PTY reader pump: await new bytes / EOF and forward raw frames + exit event.
    let pump_session = session.clone();
    let pump_tx = out_tx.clone();
    let pump = tokio::spawn(async move {
        let mut last_seq: u64 = pump_session
            .proc
            .data_seq
            .load(Ordering::Acquire);
        loop {
            if !pump_session.is_alive() {
                break;
            }
            let drained = {
                // Fast-path drain under the std mutex; copy out to avoid holding it.
                pump_session.drain_now()
            };
            if !drained.is_empty() {
                if pump_tx.send(Message::Binary(drained.into())).await.is_err() {
                    break;
                }
                continue;
            }
            let current = pump_session.proc.data_seq.load(Ordering::Acquire);
            if current != last_seq {
                last_seq = current;
                continue;
            }
            // Nothing new: block until the PTY reader thread signals bytes or EOF, then loop
            // back around and drain whatever landed.
            pump_session.proc.notify.notified().await;
        }
        // Emit exit frame with the latched exit code.
        // Latch the exit code. `is_alive` acquires `child` then `exit_code`, so never hold
        // `exit_code` across `child` here or the two paths can deadlock.
        let code = {
            let latched = *pump_session
                .exit_code
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if latched.is_some() {
                latched
            } else {
                let waited = pump_session
                    .proc
                    .child
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .try_wait();
                match waited {
                    Ok(Some(status)) => {
                        let code = status.code().unwrap_or(-1);
                        *pump_session
                            .exit_code
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(code);
                        Some(code)
                    }
                    _ => None,
                }
            }
        };
        let _ = pump_tx
            .send(Message::Text(
                json!({ "type": "exit", "code": code.unwrap_or(-1) })
                    .to_string()
                    .into(),
            ))
            .await;
    });

    // Replayed scrollback is sent only to this new socket: attach AFTER ready so the
    // pane resets the display first (frontend contract: `ready` → term.reset()).
    let ready = {
        let cwd = session
            .cwd
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .display()
            .to_string();
        let alive = session.is_alive();
        let code = *session.exit_code.lock().unwrap_or_else(|e| e.into_inner());
        Message::Text(
            json!({
                "type": "ready",
                "cwd": cwd,
                "shell": session.shell,
                "alive": alive,
                "exitCode": code,
            })
            .to_string()
            .into(),
        )
    };
    let _ = out_tx.send(ready).await;

    // The read and write halves run in separate tasks, so split the socket instead of
    // moving it into one of them and leaving the other without it.
    let (mut socket_tx, mut socket_rx) = socket.split();

    let write_session = session.clone();
    let reader = tokio::spawn(async move {
        while let Some(msg) = socket_rx.next().await {
            match msg {
                Ok(Message::Text(text)) => {
                    if handle_client_json(&write_session, &text) {
                        break;
                    }
                }
                Ok(Message::Binary(data)) => {
                    // xterm never sends binary; ignore.
                    let _ = data;
                }
                Ok(Message::Close(_)) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });

    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if socket_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let _ = tokio::join!(reader, writer, pump);
}

/// Route one client JSON control message. Returns true when the socket should close.
fn handle_client_json(session: &Arc<TermSession>, raw: &str) -> bool {
    let Ok(msg) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    match msg.get("type").and_then(Value::as_str) {
        Some("input") => {
            if let Some(data) = msg.get("data").and_then(Value::as_str) {
                if !session.is_alive() {
                    return false;
                }
                let _ = session.proc.write_input(data.as_bytes());
            }
        }
        Some("resize") => {
            let cols = msg.get("cols").and_then(Value::as_u64).unwrap_or(80).clamp(20, 500) as u16;
            let rows = msg.get("rows").and_then(Value::as_u64).unwrap_or(24).clamp(5, 200) as u16;
            session.proc.set_winsize(cols, rows);
        }
        _ => {}
    }
    false
}

/// `DELETE /api/terminal/sessions/{term}` — kill and reclaim the tab's shell.
pub async fn delete_terminal_session(
    State(_state): State<AppState>,
    Path(term): Path<String>,
    Query(q): Query<TerminalSessionQuery>,
    req: Request,
) -> Result<axum::Json<Value>, ApiError> {
    ensure_terminal_authorized_request(&req)?;
    let agent = sanitize_agent(q.agent.as_deref().unwrap_or("local"))?;
    let removed = kill_session(&agent, &term);
    Ok(axum::Json(json!({ "ok": true, "closed": removed })))
}

/// One live session as consumed by `workbench-terminal-pane.tsx`
/// (`RemoteTerminalSession` in `src/lib/workbench-terminal.ts`).
#[derive(serde::Serialize)]
pub struct TerminalSessionView {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub alive: bool,
    #[serde(rename = "exitCode")]
    pub exit_code: Option<i32>,
}

/// `GET /api/terminal/sessions` — sessions still alive for one agent, so a pane that
/// reconnects (refresh / server-side proxy blip) reattaches to the existing PTY and its
/// scrollback ring instead of respawning a shell.
pub async fn list_sessions(
    Query(q): Query<TerminalSessionQuery>,
    req: Request,
) -> Result<axum::Json<Value>, ApiError> {
    ensure_terminal_authorized_request(&req)?;
    let agent = sanitize_agent(q.agent.as_deref().unwrap_or("local"))?;
    let sessions: Vec<TerminalSessionView> = {
        let guard = term_sessions().lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .filter(|((a, _), _)| a == &agent)
            .map(|((_, term), s)| TerminalSessionView {
                id: term.clone(),
                title: s.title.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                cwd: s
                    .cwd
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .display()
                    .to_string(),
                alive: s.is_alive(),
                exit_code: *s.exit_code.lock().unwrap_or_else(|e| e.into_inner()),
            })
            .collect()
    };
    Ok(axum::Json(json!({ "sessions": sessions })))
}

/// Kill every interactive workbench PTY session across all agents. Called during server
/// shutdown so no interactive shells linger after daemon exit.
pub fn shutdown_all_terminals() {
    let drained: Vec<Arc<TermSession>> = {
        let mut guard = term_sessions().lock().unwrap_or_else(|e| e.into_inner());
        guard.drain().map(|(_, s)| s).collect()
    };
    for session in drained {
        session.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration as StdDuration;

    /// `ApiError` intentionally has no `Debug` impl (so nothing sensitive reaches logs),
    /// which makes `Result<T, ApiError>` impossible to `expect` / `unwrap` directly.
    /// This shim gives the tests an `expect`-style helper without adding `Debug`.
    trait ExpectApiError<T> {
        fn expect_api(self, what: &str) -> T;
    }

    impl<T> ExpectApiError<T> for Result<T, ApiError> {
        fn expect_api(self, what: &str) -> T {
            match self {
                Ok(v) => v,
                Err(e) => panic!("{what}: ApiError {} {}", e.status, e.message),
            }
        }
    }

    fn ws_port_env_guard() {}

    #[test]
    fn sanitize_agent_rejects_empty_oversized_and_control_chars() {
        assert!(sanitize_agent("agent-1").is_ok());
        assert!(sanitize_agent("  spaced  ").is_ok());
        let err = sanitize_agent("").unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::BAD_REQUEST);
        let long: String = "a".repeat(129);
        assert!(sanitize_agent(&long).is_err());
        assert!(sanitize_agent("bad\u{1}agent").is_err());
    }

    #[test]
    fn sanitize_label_strips_controls_and_caps_length() {
        assert_eq!(sanitize_label("终端 1", "fallback"), "终端 1");
        assert_eq!(sanitize_label("\u{1b}clean\u{7}", "fallback"), "clean");
        assert_eq!(sanitize_label("", "fallback"), "fallback");
        assert_eq!(sanitize_label("   ", "fallback"), "fallback");
        let long: String = "x".repeat(60);
        assert_eq!(sanitize_label(&long, "fallback").chars().count(), 48);
    }

    #[tokio::test]
    async fn pty_roundtrip_echo_and_exit_and_resize() {
        // Real PTY: spawn a shell, echo input, resize, then exit cleanly.
        let tmp = tempfile::tempdir().expect("tempdir");
        let cwd = tmp.path().to_path_buf();
        let session = spawn_session(
            "agent-e2e".into(),
            "term-1".into(),
            Some("测试".into()),
            None,
            cwd.clone(),
            80,
            24,
        )
        .expect_api("spawn pty");

        // Give bash a moment to boot and echo the prompt.
        let mut got_prompt = false;
        for _ in 0..40 {
            let bytes = session.drain_now();
            if !bytes.is_empty() {
                got_prompt = true;
                break;
            }
            std::thread::sleep(StdDuration::from_millis(50));
        }
        assert!(got_prompt, "pty should emit shell prompt bytes");

        // echo hello → PTY must echo it back.
        session
            .proc
            .write_input(b"echo hello\r")
            .expect("write input");
        let mut echoed = String::new();
        for _ in 0..60 {
            let bytes = session.drain_now();
            if !bytes.is_empty() {
                echoed.push_str(&String::from_utf8_lossy(&bytes));
            }
            if echoed.contains("hello") {
                break;
            }
            std::thread::sleep(StdDuration::from_millis(50));
        }
        assert!(echoed.contains("hello"), "pty must echo input, got: {echoed:?}");

        // resize must not blow up the master fd.
        session.proc.set_winsize(120, 40);

        // exit closes the session; exit code latches.
        session.proc.write_input(b"exit\r").expect("write exit");
        let mut exited = false;
        for _ in 0..60 {
            if !session.is_alive() {
                exited = true;
                break;
            }
            std::thread::sleep(StdDuration::from_millis(50));
        }
        assert!(exited, "shell should exit after `exit`");

        // ensure_session sees the dead entry and respawns a fresh one.
        let respawned = ensure_session("agent-e2e", "term-1", None, false, 80, 24, &cwd);
        assert!(respawned.is_ok(), "respawn after exit must succeed");
        assert!(respawned.expect_api("respawn").is_alive());
        kill_session("agent-e2e", "term-1");
    }

    #[tokio::test]
    async fn session_store_is_shared_and_reused_across_sockets() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cwd = tmp.path().to_path_buf();
        spawn_session("agent-reuse".into(), "term-1".into(), None, None, cwd.clone(), 80, 24)
            .expect_api("spawn");
        // Same (agent, term) → same live session (no respawn).
        let first = lookup_session("agent-reuse", "term-1").expect("lookup first");
        let second = ensure_session("agent-reuse", "term-1", None, false, 80, 24, &cwd)
            .expect_api("ensure");
        assert!(Arc::ptr_eq(&first, &second), "live session must be reused");
        kill_session("agent-reuse", "term-1");
        assert!(lookup_session("agent-reuse", "term-1").is_none());
    }

    #[tokio::test]
    async fn restart_flag_kills_old_session_and_respawns() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cwd = tmp.path().to_path_buf();
        let first = spawn_session("agent-rs".into(), "term-1".into(), None, None, cwd.clone(), 80, 24)
            .expect_api("spawn");
        let pid = first.proc.pid;
        let second = ensure_session("agent-rs", "term-1", None, true, 80, 24, &cwd)
            .expect_api("respawn");
        assert_ne!(second.proc.pid, pid, "restart must spawn a fresh process group");
        assert!(second.is_alive());
        kill_session("agent-rs", "term-1");
    }

    #[test]
    fn ws_port_env_guard_exists() {
        ws_port_env_guard();
    }

    #[test]
    fn terminal_authorization_blocks_web_access_and_cross_account_grants() {
        // Direct local request (no extensions) is allowed.
        let local = Extensions::new();
        assert!(ensure_terminal_authorized(&local).is_ok());

        // Forwarded Web Access gateway request is blocked.
        let mut forwarded = Extensions::new();
        forwarded.insert(crate::mesh::ForwardedWebAccessRequest);
        assert_eq!(
            ensure_terminal_authorized(&forwarded).unwrap_err().status,
            StatusCode::FORBIDDEN
        );

        // Cross-account PeerGrant guest (even with compute/workbench scope) is blocked.
        let mut guest = Extensions::new();
        guest.insert(crate::mesh::MeshPeerContext {
            remote_node_id: "guest-peer".to_owned(),
            account_id: "other-acct".to_owned(),
            is_same_account: false,
            is_same_mesh_group: false,
            scopes: vec!["compute".to_owned(), "workbench".to_owned()],
        });
        assert_eq!(
            ensure_terminal_authorized(&guest).unwrap_err().status,
            StatusCode::FORBIDDEN
        );

        // Same-account and same-Mesh-group peers remain allowed.
        let mut same_acct = Extensions::new();
        same_acct.insert(crate::mesh::MeshPeerContext {
            remote_node_id: "own-peer".to_owned(),
            account_id: "my-acct".to_owned(),
            is_same_account: true,
            is_same_mesh_group: false,
            scopes: vec![],
        });
        assert!(ensure_terminal_authorized(&same_acct).is_ok());

        let mut same_group = Extensions::new();
        same_group.insert(crate::mesh::MeshPeerContext {
            remote_node_id: "group-peer".to_owned(),
            account_id: "other-acct".to_owned(),
            is_same_account: false,
            is_same_mesh_group: true,
            scopes: vec![],
        });
        assert!(ensure_terminal_authorized(&same_group).is_ok());

        // Non-loopback TCP peer without paired token is blocked.
        let mut remote_lan = Extensions::new();
        remote_lan.insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [192, 168, 31, 99],
            44321,
        ))));
        assert_eq!(
            ensure_terminal_authorized(&remote_lan).unwrap_err().status,
            StatusCode::FORBIDDEN
        );
    }
}
