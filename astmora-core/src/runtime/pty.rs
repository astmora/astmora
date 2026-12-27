use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tokio::sync::watch;
use uuid::Uuid;

use crate::domain::{redact_secrets_in_text, TempSecretFile};

use super::{
    sandbox::{prepare_command_wrapper, prepare_sandbox, SandboxConfig},
    tools::{resolve_path, ToolExecutionOutput},
};

const MAX_PTYS_PER_SESSION: usize = 4;
const MAX_RING_BUFFER_BYTES: usize = 256 * 1024;
const MAX_RETURN_OUTPUT_BYTES: usize = 24 * 1024;
const DEFAULT_WAIT_MS: u64 = 600;
const MAX_WAIT_MS: u64 = 30_000;
const OUTPUT_SETTLE_MS: u64 = 120;

#[cfg(unix)]
mod unix_pty {
    use std::{
        collections::VecDeque,
        ffi::{c_char, c_int, c_ulong, CString},
        fs::File,
        io::{self, Read, Write},
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        path::Path,
        sync::{
            atomic::{AtomicBool, AtomicU64, Ordering},
            Arc, Mutex,
        },
    };

    use tokio::sync::Notify;

    use crate::runtime::sandbox::{CommandWrapper, PreparedSandbox};

    const O_RDWR: c_int = 2;
    #[cfg(target_os = "linux")]
    const O_NOCTTY: c_int = 0o400;
    #[cfg(target_os = "linux")]
    const O_CLOEXEC: c_int = 0o2000000;
    #[cfg(target_os = "macos")]
    const O_NOCTTY: c_int = 0x20000;
    #[cfg(target_os = "macos")]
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

    /// Idempotently SIGKILL the entire process group led by `pid`.
    ///
    /// The `group_reaped` latch guarantees at most ONE `kill(-pgid, 9)` per PTY lifetime,
    /// eliminating PID/PGID reuse mis-kills once the group leader has already been reaped.
    pub fn kill_pgid_once(pid: u32, group_reaped: &AtomicBool) -> bool {
        if group_reaped.swap(true, Ordering::AcqRel) {
            return false;
        }
        if let Ok(pgid) = i32::try_from(pid) {
            if pgid > 0 {
                // SAFETY: `setsid()` in `pre_exec` made `pid` the sole session/process-group leader.
                unsafe {
                    kill(-pgid, 9);
                }
                return true;
            }
        }
        false
    }

    pub struct SpawnedPty {
        pub child: tokio::process::Child,
        pub pid: u32,
        pub writer: Mutex<File>,
        pub buffer: Arc<Mutex<VecDeque<u8>>>,
        pub eof: Arc<AtomicBool>,
        pub notify: Arc<Notify>,
        /// Latch ensuring the process group is killed at most once (see [`kill_pgid_once`]).
        pub group_reaped: Arc<AtomicBool>,
        /// Monotonic counter bumped by the reader thread after each committed buffer write.
        pub data_seq: Arc<AtomicU64>,
    }

    impl SpawnedPty {
        pub fn write_input(&self, data: &[u8]) -> io::Result<()> {
            let mut file = self.writer.lock().expect("pty writer mutex poisoned");
            file.write_all(data)?;
            file.flush()
        }

        pub fn kill_group_once(&self) -> bool {
            kill_pgid_once(self.pid, &self.group_reaped)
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
                    // SAFETY: `setsid()` in `pre_exec` made `child.pid` the sole session/process-group leader.
                    unsafe {
                        kill(-pgid, sig);
                    }
                }
            }
        }
    }

    impl Drop for SpawnedPty {
        fn drop(&mut self) {
            self.kill_group_once();
            let _ = self.child.start_kill();
        }
    }

    pub fn spawn_pty_process(
        command: Option<&str>,
        cwd: &Path,
        cols: u16,
        rows: u16,
        sandbox: Option<PreparedSandbox>,
        wrapper: Option<CommandWrapper>,
        extra_env: &std::collections::BTreeMap<String, String>,
    ) -> io::Result<SpawnedPty> {
        // 1. Allocate master PTY FD (CLOEXEC so it never leaks into unrelated execs).
        let raw_master = unsafe { posix_openpt(O_RDWR | O_NOCTTY | O_CLOEXEC) };
        if raw_master < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw_master` is a newly created valid file descriptor owned exclusively here.
        let master_owned = unsafe { OwnedFd::from_raw_fd(raw_master) };

        if unsafe { grantpt(master_owned.as_raw_fd()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { unlockpt(master_owned.as_raw_fd()) } != 0 {
            return Err(io::Error::last_os_error());
        }

        let ws = Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let _ = unsafe { ioctl(master_owned.as_raw_fd(), TIOCSWINSZ, &ws as *const Winsize) };

        let slave_cstr = resolve_slave_path(master_owned.as_raw_fd())?;

        // Convert master FD into std::fs::File and clone a separate handle for the background reader thread.
        let master_file = File::from(master_owned);
        let mut reader_file = master_file.try_clone()?;

        // 2. Spawn `bash` attached to slave PTY (with optional macOS Seatbelt wrapper or Linux Landlock pre_exec).
        let mut cmd = if let Some(w) = wrapper {
            let mut c = tokio::process::Command::new(w.program);
            c.args(w.prefix_args).arg("bash");
            c
        } else {
            tokio::process::Command::new("bash")
        };
        crate::runtime::tools::scrub_sensitive_host_env_tokio(&mut cmd);
        if let Some(script) = command.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.arg("-lc").arg(script);
        } else {
            cmd.arg("--noprofile").arg("--norc").arg("-i");
        }
        cmd.current_dir(cwd)
            .env("TERM", "dumb")
            .env("NO_COLOR", "1")
            .env("PYTHON_BASIC_REPL", "1")
            .env("COLUMNS", cols.to_string())
            .env("LINES", rows.to_string())
            .kill_on_drop(true);
        if !extra_env.is_empty() {
            cmd.envs(extra_env);
        }

        // SAFETY: closure runs between `fork` and `exec`, performing ZERO heap allocations
        // (all CStrings and Landlock rules were pre-allocated above).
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
                if let Some(ref sb) = sandbox {
                    sb.apply_in_child()?;
                }
                Ok(())
            });
        }

        let child = cmd.spawn()?;
        let pid = child.id().unwrap_or(0);

        let buffer = Arc::new(Mutex::new(VecDeque::<u8>::new()));
        let eof = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(Notify::new());
        let data_seq = Arc::new(AtomicU64::new(0));
        let group_reaped = Arc::new(AtomicBool::new(false));

        // 3. Dedicated OS reader thread draining PTY output into bounded ring buffer.
        let buf_clone = buffer.clone();
        let eof_clone = eof.clone();
        let notify_clone = notify.clone();
        let data_seq_clone = data_seq.clone();
        std::thread::Builder::new()
            .name(format!("astmora-pty-{pid}"))
            .spawn(move || {
                let mut chunk = [0u8; 4096];
                loop {
                    match reader_file.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            {
                                let mut guard = buf_clone.lock().expect("pty ring buffer poisoned");
                                let incoming = &chunk[..n];
                                if incoming.len() >= super::MAX_RING_BUFFER_BYTES {
                                    guard.clear();
                                    let tail =
                                        &incoming[incoming.len() - super::MAX_RING_BUFFER_BYTES..];
                                    guard.extend(tail.iter().copied());
                                } else {
                                    let excess = (guard.len() + incoming.len())
                                        .saturating_sub(super::MAX_RING_BUFFER_BYTES);
                                    if excess > 0 {
                                        guard.drain(..excess);
                                    }
                                    guard.extend(incoming.iter().copied());
                                }
                            }
                            // Bump the sequence AFTER releasing the buffer lock and BEFORE
                            // notifying, so a waiter that re-checks `data_seq` can never miss
                            // a write that landed between its last check and its registration.
                            data_seq_clone.fetch_add(1, Ordering::Release);
                            notify_clone.notify_waiters();
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        // On Linux, `EIO` (5) on PTY master signals all slave descriptors have closed (normal EOF).
                        Err(_) => break,
                    }
                }
                eof_clone.store(true, Ordering::Release);
                data_seq_clone.fetch_add(1, Ordering::Release);
                notify_clone.notify_waiters();
            })?;

        Ok(SpawnedPty {
            child,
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
            let cstr = unsafe { std::ffi::CStr::from_ptr(ptr) };
            Ok(cstr.to_owned())
        }
    }
}

#[cfg(unix)]
struct PtySession {
    id: String,
    agent_id: String,
    session_id: String,
    command: String,
    cwd: PathBuf,
    created_at: DateTime<Utc>,
    exit_code: Option<i32>,
    proc: unix_pty::SpawnedPty,
    redact_secrets: Vec<(String, String)>,
    _temp_files: Vec<TempSecretFile>,
}

#[cfg(unix)]
impl PtySession {
    fn refresh_exit_status(&mut self) -> bool {
        if self.exit_code.is_some() {
            return false;
        }
        match self.proc.child.try_wait() {
            Ok(Some(status)) => {
                self.exit_code = Some(status.code().unwrap_or(-1));
                // Reap the whole process group NOW, while the PGID cannot yet have been
                // reused. This also latches `group_reaped`, making the later `Drop` a no-op.
                self.proc.kill_group_once();
                false
            }
            Ok(None) => true,
            Err(_) => {
                self.exit_code = Some(-1);
                self.proc.kill_group_once();
                false
            }
        }
    }

    fn drain_output(&self) -> String {
        let mut guard = self.proc.buffer.lock().expect("pty ring buffer poisoned");
        if guard.is_empty() {
            return String::new();
        }
        let bytes: Vec<u8> = guard.drain(..).collect();
        let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
        let cleaned = strip_ansi_escapes(&text);
        let scrubbed = if self.redact_secrets.is_empty() {
            cleaned
        } else {
            redact_secrets_in_text(&cleaned, &self.redact_secrets)
        };
        truncate_tail_utf8(&scrubbed, MAX_RETURN_OUTPUT_BYTES)
    }

    fn buffered_len(&self) -> usize {
        self.proc
            .buffer
            .lock()
            .expect("pty ring buffer poisoned")
            .len()
    }
}

/// Immutable map entry keeping kill-critical data OUTSIDE the per-session async mutex, so
/// `close_for_session` / `close_all` can always terminate a PTY without `try_lock()` races.
#[cfg(unix)]
struct PtyEntry {
    agent_id: String,
    session_id: String,
    pid: u32,
    group_reaped: Arc<std::sync::atomic::AtomicBool>,
    session: Arc<tokio::sync::Mutex<PtySession>>,
}

/// A PTY is safe to reap only when the child exited, the reader thread saw EOF, AND every
/// buffered byte has already been handed to the caller (never drop unread output).
#[cfg(unix)]
fn is_exited_and_drained(s: &PtySession) -> bool {
    s.exit_code.is_some()
        && s.proc.eof.load(std::sync::atomic::Ordering::Acquire)
        && s.buffered_len() == 0
}

/// Manages persistent interactive PTY sessions scoped to `(agent_id, session_id)` with
/// Landlock OS sandbox enforcement and clean process-group reaping on close/shutdown.
#[derive(Clone, Default)]
pub struct PtyManager {
    #[cfg(unix)]
    sessions: Arc<Mutex<HashMap<String, PtyEntry>>>,
}

impl PtyManager {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(unix)]
    pub async fn execute(
        &self,
        agent_id: &str,
        session_id: &str,
        args: &Value,
        base_cwd: &Path,
        sandbox: Option<&SandboxConfig>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        let empty_env = BTreeMap::new();
        self.execute_with_credentials(
            agent_id,
            session_id,
            args,
            base_cwd,
            sandbox,
            &empty_env,
            Vec::new(),
            Vec::new(),
            cancel_rx,
        )
        .await
    }

    #[cfg(unix)]
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_with_credentials(
        &self,
        agent_id: &str,
        session_id: &str,
        args: &Value,
        base_cwd: &Path,
        sandbox: Option<&SandboxConfig>,
        extra_env: &BTreeMap<String, String>,
        redact_secrets: Vec<(String, String)>,
        temp_files: Vec<TempSecretFile>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        match action.as_str() {
            "start" | "open" => {
                self.exec_start(
                    agent_id,
                    session_id,
                    args,
                    base_cwd,
                    sandbox,
                    extra_env,
                    redact_secrets,
                    temp_files,
                    cancel_rx,
                )
                .await
            }
            "write" | "send" => {
                self.exec_write(agent_id, session_id, args, cancel_rx).await
            }
            "read" | "poll" => {
                self.exec_read(agent_id, session_id, args, cancel_rx).await
            }
            "close" | "kill" => self.exec_close(agent_id, session_id, args).await,
            "list" => self.exec_list(agent_id, session_id).await,
            other => ToolExecutionOutput::err(format!(
                "invalid pty action `{other}` (expected `start`, `write`, `read`, `close`, or `list`)"
            )),
        }
    }

    #[cfg(not(unix))]
    pub async fn execute(
        &self,
        _agent_id: &str,
        _session_id: &str,
        _args: &Value,
        _base_cwd: &Path,
        _sandbox: Option<&SandboxConfig>,
        _cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        ToolExecutionOutput::err("persistent `pty` tool is only supported on Unix platforms")
    }

    #[cfg(not(unix))]
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_with_credentials(
        &self,
        _agent_id: &str,
        _session_id: &str,
        _args: &Value,
        _base_cwd: &Path,
        _sandbox: Option<&SandboxConfig>,
        _extra_env: &BTreeMap<String, String>,
        _redact_secrets: Vec<(String, String)>,
        _temp_files: Vec<TempSecretFile>,
        _cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        ToolExecutionOutput::err("persistent `pty` tool is only supported on Unix platforms")
    }

    #[cfg(unix)]
    #[allow(clippy::too_many_arguments)]
    async fn exec_start(
        &self,
        agent_id: &str,
        session_id: &str,
        args: &Value,
        base_cwd: &Path,
        sandbox: Option<&SandboxConfig>,
        extra_env: &BTreeMap<String, String>,
        redact_secrets: Vec<(String, String)>,
        temp_files: Vec<TempSecretFile>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        if *cancel_rx.borrow() {
            return ToolExecutionOutput::err("pty cancelled");
        }

        // Enforce per-session live PTY cap (reaping already-exited AND fully drained sessions
        // first so neither FDs nor `TempSecretFile`s leak).
        let scoped: Vec<(String, Arc<tokio::sync::Mutex<PtySession>>)> = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(_, e)| e.agent_id == agent_id && e.session_id == session_id)
                .map(|(id, e)| (id.clone(), e.session.clone()))
                .collect()
        };
        let mut active_in_session = 0usize;
        let mut reaped_ids = Vec::new();
        for (id, h) in scoped {
            let mut s = h.lock().await;
            let running = s.refresh_exit_status();
            if is_exited_and_drained(&s) {
                reaped_ids.push(id);
            } else if running {
                active_in_session += 1;
            }
        }
        if !reaped_ids.is_empty() {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            for id in &reaped_ids {
                guard.remove(id);
            }
        }
        if active_in_session >= MAX_PTYS_PER_SESSION {
            return ToolExecutionOutput::err(format!(
                "session already has {active_in_session} active PTY sessions (limit {MAX_PTYS_PER_SESSION}); close one via `pty(action=\"close\", pty_id=...)` first"
            ));
        }

        let command = args
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(|raw| resolve_path(raw, base_cwd))
            .unwrap_or_else(|| base_cwd.to_path_buf());
        if !cwd.is_dir() {
            return ToolExecutionOutput::err(format!("cwd is not a directory: {}", cwd.display()));
        }
        let cols = args
            .get("cols")
            .and_then(Value::as_u64)
            .unwrap_or(120)
            .clamp(20, 300) as u16;
        let rows = args
            .get("rows")
            .and_then(Value::as_u64)
            .unwrap_or(36)
            .clamp(5, 120) as u16;
        let wait_ms = args
            .get("wait_ms")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_WAIT_MS)
            .min(MAX_WAIT_MS);

        let prepared_sb = sandbox.and_then(prepare_sandbox);
        let wrapper = sandbox.and_then(|cfg| prepare_command_wrapper(cfg, true));
        let spawned = match unix_pty::spawn_pty_process(
            command,
            &cwd,
            cols,
            rows,
            prepared_sb,
            wrapper,
            extra_env,
        ) {
            Ok(p) => p,
            Err(err) => return ToolExecutionOutput::err(format!("failed to start PTY: {err}")),
        };

        let pty_id = format!("pty-{}", &Uuid::new_v4().simple().to_string()[..8]);
        let pid = spawned.pid;
        let group_reaped = spawned.group_reaped.clone();
        let handle = Arc::new(tokio::sync::Mutex::new(PtySession {
            id: pty_id.clone(),
            agent_id: agent_id.to_owned(),
            session_id: session_id.to_owned(),
            command: command.unwrap_or("bash").to_owned(),
            cwd: cwd.clone(),
            created_at: Utc::now(),
            exit_code: None,
            proc: spawned,
            redact_secrets,
            _temp_files: temp_files,
        }));

        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                pty_id.clone(),
                PtyEntry {
                    agent_id: agent_id.to_owned(),
                    session_id: session_id.to_owned(),
                    pid,
                    group_reaped,
                    session: handle.clone(),
                },
            );

        let (output, running, exit_code) =
            wait_and_drain(&handle, Duration::from_millis(wait_ms), cancel_rx).await;

        // Reap immediately when the one-shot command already exited and its output was fully
        // drained. Session lock is already released here, so locking `self.sessions` is safe.
        {
            let mut s = handle.lock().await;
            let reaped = !running && is_exited_and_drained(&s);
            if reaped {
                s.refresh_exit_status();
            }
            drop(s);
            if reaped {
                self.sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&pty_id);
            }
        }

        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "pty_id": pty_id,
            "pid": pid,
            "cwd": cwd.display().to_string(),
            "running": running,
            "exit_code": exit_code,
            "output": output,
        }))
    }

    #[cfg(unix)]
    async fn exec_write(
        &self,
        agent_id: &str,
        session_id: &str,
        args: &Value,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        let Some(pty_id) = args.get("pty_id").and_then(Value::as_str).map(str::trim) else {
            return ToolExecutionOutput::err("missing required parameter: pty_id");
        };
        let Some(input) = args.get("input").and_then(Value::as_str) else {
            return ToolExecutionOutput::err("missing required parameter: input");
        };
        let wait_ms = args
            .get("wait_ms")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_WAIT_MS)
            .min(MAX_WAIT_MS);

        let Some(handle) = self.get_scoped(agent_id, session_id, pty_id).await else {
            return ToolExecutionOutput::err(format!("pty session not found: {pty_id}"));
        };

        {
            let mut s = handle.lock().await;
            if !s.refresh_exit_status() {
                let tail = s.drain_output();
                let reaped = is_exited_and_drained(&s);
                drop(s);
                if reaped {
                    self.sessions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(pty_id);
                }
                return ToolExecutionOutput::err(format!(
                    "pty `{pty_id}` has already exited (exit_code={:?}); remaining output: {tail}",
                    {
                        let s = handle.lock().await;
                        s.exit_code
                    }
                ));
            }
            if let Err(err) = s.proc.write_input(input.as_bytes()) {
                return ToolExecutionOutput::err(format!(
                    "failed writing to pty `{pty_id}`: {err}"
                ));
            }
        }

        let (output, running, exit_code) =
            wait_and_drain(&handle, Duration::from_millis(wait_ms), cancel_rx).await;

        if !running {
            let mut s = handle.lock().await;
            let reaped = is_exited_and_drained(&s);
            if reaped {
                s.refresh_exit_status();
            }
            drop(s);
            if reaped {
                self.sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(pty_id);
            }
        }

        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "pty_id": pty_id,
            "running": running,
            "exit_code": exit_code,
            "output": output,
        }))
    }

    #[cfg(unix)]
    async fn exec_read(
        &self,
        agent_id: &str,
        session_id: &str,
        args: &Value,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        let Some(pty_id) = args.get("pty_id").and_then(Value::as_str).map(str::trim) else {
            return ToolExecutionOutput::err("missing required parameter: pty_id");
        };
        let wait_ms = args
            .get("wait_ms")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_WAIT_MS)
            .min(MAX_WAIT_MS);

        let Some(handle) = self.get_scoped(agent_id, session_id, pty_id).await else {
            return ToolExecutionOutput::err(format!("pty session not found: {pty_id}"));
        };

        let (output, running, exit_code) =
            wait_and_drain(&handle, Duration::from_millis(wait_ms), cancel_rx).await;

        if !running {
            let mut s = handle.lock().await;
            let reaped = is_exited_and_drained(&s);
            if reaped {
                s.refresh_exit_status();
            }
            drop(s);
            if reaped {
                self.sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(pty_id);
            }
        }

        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "pty_id": pty_id,
            "running": running,
            "exit_code": exit_code,
            "output": output,
        }))
    }

    #[cfg(unix)]
    async fn exec_close(
        &self,
        agent_id: &str,
        session_id: &str,
        args: &Value,
    ) -> ToolExecutionOutput {
        let Some(pty_id) = args.get("pty_id").and_then(Value::as_str).map(str::trim) else {
            return ToolExecutionOutput::err("missing required parameter: pty_id");
        };
        let Some(handle) = self.get_scoped(agent_id, session_id, pty_id).await else {
            return ToolExecutionOutput::err(format!("pty session not found: {pty_id}"));
        };

        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(pty_id);

        let (output, exit_code) = {
            let mut s = handle.lock().await;
            if s.refresh_exit_status() {
                s.proc.signal_group(15); // SIGTERM
                tokio::time::sleep(Duration::from_millis(40)).await;
                if s.refresh_exit_status() {
                    s.proc.signal_group(9); // SIGKILL
                    let _ = s.proc.child.kill().await;
                }
            }
            let _ = s.refresh_exit_status();
            (s.drain_output(), s.exit_code)
        };

        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "pty_id": pty_id,
            "closed": true,
            "exit_code": exit_code,
            "output": output,
        }))
    }

    #[cfg(unix)]
    async fn exec_list(&self, agent_id: &str, session_id: &str) -> ToolExecutionOutput {
        let handles: Vec<Arc<tokio::sync::Mutex<PtySession>>> = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(_, e)| e.agent_id == agent_id && e.session_id == session_id)
                .map(|(_, e)| e.session.clone())
                .collect()
        };
        let mut items = Vec::new();
        for h in handles {
            let mut s = h.lock().await;
            if s.agent_id != agent_id || s.session_id != session_id {
                continue;
            }
            let running = s.refresh_exit_status();
            items.push(json!({
                "pty_id": s.id,
                "pid": s.proc.pid,
                "command": s.command,
                "cwd": s.cwd.display().to_string(),
                "running": running,
                "exit_code": s.exit_code,
                "buffered_bytes": s.buffered_len(),
                "created_at": s.created_at,
            }));
        }
        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "sessions": items,
        }))
    }

    #[cfg(unix)]
    async fn get_scoped(
        &self,
        agent_id: &str,
        session_id: &str,
        pty_id: &str,
    ) -> Option<Arc<tokio::sync::Mutex<PtySession>>> {
        let handle = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get(pty_id)?;
            if entry.agent_id != agent_id || entry.session_id != session_id {
                return None;
            }
            entry.session.clone()
        };
        Some(handle)
    }

    /// Terminate and clean up all PTY sessions owned by `(agent_id, session_id)`.
    pub fn close_for_session(&self, agent_id: &str, session_id: &str) {
        #[cfg(unix)]
        {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let doomed: Vec<(String, u32, Arc<std::sync::atomic::AtomicBool>)> = guard
                .iter()
                .filter(|(_, e)| e.agent_id == agent_id && e.session_id == session_id)
                .map(|(id, e)| (id.clone(), e.pid, e.group_reaped.clone()))
                .collect();
            for (id, pid, group_reaped) in doomed {
                guard.remove(&id);
                // Lock-free kill: never `try_lock()` the session mutex (a concurrent reader
                // would otherwise cause a silent skip and leak the whole process group).
                unix_pty::kill_pgid_once(pid, &group_reaped);
            }
        }
        #[cfg(not(unix))]
        let _ = (agent_id, session_id);
    }

    /// Terminate and release all active PTY sessions across the entire runtime (shutdown / stop_all).
    pub fn close_all(&self) {
        #[cfg(unix)]
        {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            for (_, entry) in guard.drain() {
                unix_pty::kill_pgid_once(entry.pid, &entry.group_reaped);
            }
        }
    }
}

#[cfg(unix)]
async fn wait_and_drain(
    handle: &Arc<tokio::sync::Mutex<PtySession>>,
    max_wait: Duration,
    cancel_rx: &mut watch::Receiver<bool>,
) -> (String, bool, Option<i32>) {
    let (notify, eof, data_seq) = {
        let s = handle.lock().await;
        (
            s.proc.notify.clone(),
            s.proc.eof.clone(),
            s.proc.data_seq.clone(),
        )
    };

    let deadline = Instant::now() + max_wait;
    let settle = Duration::from_millis(OUTPUT_SETTLE_MS);
    let mut saw_data = {
        let s = handle.lock().await;
        s.buffered_len() > 0
    };
    let mut seen_seq = data_seq.load(std::sync::atomic::Ordering::Acquire);

    while !max_wait.is_zero() {
        let now = Instant::now();
        if now >= deadline || *cancel_rx.borrow() {
            break;
        }
        let step_timeout = if saw_data {
            (deadline - now).min(settle)
        } else {
            (deadline - now).min(Duration::from_millis(200))
        };

        // Register into the waiter queue BEFORE re-checking state, otherwise a `notify_waiters()`
        // landing between the check and the `select!` would be lost forever.
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        if eof.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        let cur = data_seq.load(std::sync::atomic::Ordering::Acquire);
        if cur != seen_seq {
            seen_seq = cur;
            saw_data = true;
            continue;
        }

        let wait_cancel = async {
            loop {
                if *cancel_rx.borrow() {
                    break;
                }
                if cancel_rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };

        let woke_on_data = tokio::select! {
            biased;
            () = wait_cancel => break,
            () = &mut notified => true,
            () = tokio::time::sleep(step_timeout) => false,
        };
        seen_seq = data_seq.load(std::sync::atomic::Ordering::Acquire);

        if woke_on_data {
            let has_bytes = {
                let s = handle.lock().await;
                s.buffered_len() > 0
            };
            if has_bytes {
                saw_data = true;
            }
            if eof.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
        } else {
            if saw_data {
                // Output settled cleanly after burst.
                break;
            }
            let running = {
                let mut s = handle.lock().await;
                s.refresh_exit_status()
            };
            if !running {
                break;
            }
        }
    }

    let mut s = handle.lock().await;
    let running = s.refresh_exit_status();
    // The reader thread may need a few ms after `try_wait()` reports exit to observe `EIO`
    // and set `eof`; yield briefly so one-shot commands reap deterministically.
    if !running && !eof.load(std::sync::atomic::Ordering::Acquire) {
        drop(s);
        tokio::time::sleep(Duration::from_millis(20)).await;
        s = handle.lock().await;
    }
    let exit_code = s.exit_code;
    let output = s.drain_output();
    (output, running, exit_code)
}

fn strip_ansi_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                // CSI sequence: ESC [ ... <0x40..=0x7E>
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC sequence: ESC ] ... (BEL or ESC \)
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // 2-byte ESC sequence (e.g. ESC =, ESC >)
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if ch == '\r' {
            continue;
        }
        out.push(ch);
    }
    out
}

fn truncate_tail_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…[truncated earlier output]\n{}", &text[start..])
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::runtime::sandbox::{probe_sandbox_status, SandboxLevel};
    use tempfile::tempdir;

    #[tokio::test]
    async fn pty_preserves_shell_state_handles_ctrl_c_and_cleans_up_process_group() {
        let dir = tempdir().unwrap();
        let mgr = PtyManager::new();
        let (_tx, mut cancel_rx) = watch::channel(false);

        // 1. Start persistent interactive bash PTY
        let start = mgr
            .execute(
                "software-lead",
                "main",
                &json!({ "action": "start", "wait_ms": 500 }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        assert!(start.ok, "pty start failed: {}", start.content);
        let sp: Value = serde_json::from_str(&start.content).unwrap();
        let pty_id = sp["pty_id"].as_str().unwrap().to_owned();
        assert_eq!(sp["running"], true);

        // 2. Set an env var in turn 1, read it back in turn 2 (proves stateful persistent PTY!)
        let w1 = mgr
            .execute(
                "software-lead",
                "main",
                &json!({
                    "action": "write",
                    "pty_id": pty_id,
                    "input": "export ASTMORA_PTY_MAGIC=hello_state_42\n",
                    "wait_ms": 500
                }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        assert!(w1.ok, "pty write1 failed: {}", w1.content);

        let w2 = mgr
            .execute(
                "software-lead",
                "main",
                &json!({
                    "action": "write",
                    "pty_id": pty_id,
                    "input": "echo VALUE=$ASTMORA_PTY_MAGIC\n",
                    "wait_ms": 1000
                }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        assert!(w2.ok, "pty write2 failed: {}", w2.content);
        let w2p: Value = serde_json::from_str(&w2.content).unwrap();
        assert!(
            w2p["output"]
                .as_str()
                .unwrap()
                .contains("VALUE=hello_state_42"),
            "expected preserved env var in PTY output, got: {}",
            w2p["output"]
        );

        // 3. Start `sleep 60`, interrupt with Ctrl-C (`\x03`), and confirm shell stays alive!
        let _ = mgr
            .execute(
                "software-lead",
                "main",
                &json!({
                    "action": "write",
                    "pty_id": pty_id,
                    "input": "sleep 60\n",
                    "wait_ms": 200
                }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        let _ = mgr
            .execute(
                "software-lead",
                "main",
                &json!({
                    "action": "write",
                    "pty_id": pty_id,
                    "input": "\u{0003}",
                    "wait_ms": 300
                }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        let w3 = mgr
            .execute(
                "software-lead",
                "main",
                &json!({
                    "action": "write",
                    "pty_id": pty_id,
                    "input": "echo AFTER_SIGINT_ALIVE\n",
                    "wait_ms": 1000
                }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        assert!(
            w3.content.contains("AFTER_SIGINT_ALIVE"),
            "PTY should remain responsive after Ctrl-C, got: {}",
            w3.content
        );

        // 4. Close PTY cleanly
        let closed = mgr
            .execute(
                "software-lead",
                "main",
                &json!({ "action": "close", "pty_id": pty_id }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        assert!(closed.ok, "pty close failed: {}", closed.content);

        let listed = mgr
            .execute(
                "software-lead",
                "main",
                &json!({ "action": "list" }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        let lp: Value = serde_json::from_str(&listed.content).unwrap();
        assert_eq!(lp["sessions"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn pty_enforces_linux_landlock_workspace_write_sandbox() {
        if !probe_sandbox_status().enforced {
            return;
        }
        let target_base = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        std::fs::create_dir_all(&target_base).unwrap();
        let tmp = tempfile::tempdir_in(&target_base).unwrap();
        let ws = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let sb = SandboxConfig {
            level: SandboxLevel::WorkspaceWrite,
            writable_dirs: vec![ws.clone()],
            disable_network: false,
        };
        let mgr = PtyManager::new();
        let (_tx, mut cancel_rx) = watch::channel(false);

        let escape_file = outside.join("pty_escape.txt");
        let ok_file = ws.join("pty_ok.txt");
        let cmd = format!(
            "echo ok > '{}' && python3 -c \"open('{}','w').write('pwn')\"; echo DONE_RC=$?",
            ok_file.display(),
            escape_file.display()
        );
        let out = mgr
            .execute(
                "software-lead",
                "main",
                &json!({ "action": "start", "command": cmd, "wait_ms": 3000 }),
                &ws,
                Some(&sb),
                &mut cancel_rx,
            )
            .await;
        assert!(out.ok, "pty start failed: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let text = parsed["output"].as_str().unwrap_or("");
        assert!(
            text.contains("PermissionError") || text.contains("Permission denied"),
            "Landlock must deny outside write inside PTY! output={text}"
        );
        assert_eq!(std::fs::read_to_string(&ok_file).unwrap().trim(), "ok");
        assert!(
            !escape_file.exists(),
            "outside file must not exist under PTY Landlock"
        );
        mgr.close_all();
    }

    /// Shared probe: a PID counts as dead when it no longer exists OR has become a zombie
    /// (SIGKILLed child whose `tokio::process::Child` has not been reaped yet).
    fn process_is_dead(pid: i32) -> bool {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        if unsafe { kill(pid, 0) } != 0 {
            return true;
        }
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => {
                let state = stat
                    .rsplit(')')
                    .next()
                    .and_then(|rest| rest.trim().chars().next())
                    .unwrap_or('?');
                state == 'Z'
            }
            Err(_) => true,
        }
    }

    /// RED TEST 1 — one-shot PTY that already exited AND fully drained must be auto-reaped so
    /// neither the session entry nor its `TempSecretFile` leaks.
    #[tokio::test]
    async fn pty_auto_reaps_exited_drained_sessions_and_releases_temp_secret_files() {
        let dir = tempdir().unwrap();
        let mgr = PtyManager::new();
        let (_tx, mut cancel_rx) = watch::channel(false);

        let secret = TempSecretFile::create("pty_reap_selftest", b"super-secret-token").unwrap();
        let secret_path = secret.path().to_path_buf();
        assert!(
            secret_path.exists(),
            "precondition: temp secret file must exist"
        );

        let mut env = BTreeMap::new();
        env.insert(
            "ASTMORA_PTY_SECRET_FILE".to_owned(),
            secret_path.display().to_string(),
        );

        let out = mgr
            .execute_with_credentials(
                "software-lead",
                "main",
                &json!({
                    "action": "start",
                    "command": "echo ONE_SHOT_OK",
                    "wait_ms": 5000
                }),
                dir.path(),
                None,
                &env,
                Vec::new(),
                vec![secret],
                &mut cancel_rx,
            )
            .await;
        assert!(out.ok, "pty start failed: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        assert_eq!(
            parsed["running"], false,
            "one-shot command must have exited: {}",
            out.content
        );
        assert_eq!(
            parsed["exit_code"], 0,
            "unexpected exit code: {}",
            out.content
        );
        assert!(
            parsed["output"].as_str().unwrap().contains("ONE_SHOT_OK"),
            "expected ONE_SHOT_OK in output, got: {}",
            out.content
        );

        let listed = mgr
            .execute(
                "software-lead",
                "main",
                &json!({ "action": "list" }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        let lp: Value = serde_json::from_str(&listed.content).unwrap();
        assert_eq!(
            lp["sessions"].as_array().unwrap().len(),
            0,
            "exited + drained PTY must be auto-reaped, got: {}",
            listed.content
        );
        assert!(
            !secret_path.exists(),
            "temp secret file must be deleted after reap: {}",
            secret_path.display()
        );
    }

    /// RED TEST 2 — `close_for_session` must terminate + remove sessions even while another
    /// reader/writer holds the per-session mutex (no `try_lock` silent skip).
    #[tokio::test]
    async fn pty_close_for_session_terminates_even_when_session_mutex_is_locked() {
        let dir = tempdir().unwrap();
        let mgr = PtyManager::new();
        let (_tx, mut cancel_rx) = watch::channel(false);

        let out = mgr
            .execute(
                "software-lead",
                "main",
                &json!({ "action": "start", "command": "sleep 30", "wait_ms": 300 }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        assert!(out.ok, "pty start failed: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let pty_id = parsed["pty_id"].as_str().unwrap().to_owned();
        let pid = parsed["pid"].as_u64().unwrap() as i32;

        // Simulate a concurrent read/write turn holding the per-session mutex.
        let handle = {
            let guard = mgr.sessions.lock().expect("pty map poisoned");
            guard
                .get(&pty_id)
                .expect("session must be registered")
                .session
                .clone()
        };
        let session_guard = handle.lock().await;

        // Must remove + kill WITHOUT needing the session mutex.
        mgr.close_for_session("software-lead", "main");

        let remaining = mgr.sessions.lock().expect("pty map poisoned").len();
        assert_eq!(
            remaining, 0,
            "close_for_session must remove the entry even while its session mutex is held"
        );

        drop(session_guard);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            process_is_dead(pid),
            "process group must be terminated even when session mutex was held (pid={pid})"
        );
    }

    /// TEST 3 — `kill_pgid_once` must be idempotent so a reaped PGID can never be killed twice
    /// (which would hit an unrelated process after PID/PGID reuse).
    #[tokio::test]
    async fn pty_kill_group_once_is_idempotent_after_exit() {
        let dir = tempdir().unwrap();
        let mgr = PtyManager::new();
        let (_tx, mut cancel_rx) = watch::channel(false);

        let out = mgr
            .execute(
                "software-lead",
                "main",
                &json!({ "action": "start", "command": "sleep 30", "wait_ms": 200 }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        assert!(out.ok, "pty start failed: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let pty_id = parsed["pty_id"].as_str().unwrap().to_owned();

        let (pid, group_reaped) = {
            let guard = mgr.sessions.lock().expect("pty map poisoned");
            let entry = guard.get(&pty_id).expect("session must be registered");
            (entry.pid, entry.group_reaped.clone())
        };

        assert!(
            !group_reaped.load(std::sync::atomic::Ordering::Acquire),
            "process group must not be marked reaped while the child is still running"
        );

        let first = unix_pty::kill_pgid_once(pid, &group_reaped);
        assert!(first, "first kill_pgid_once must report it sent SIGKILL");
        assert!(
            group_reaped.load(std::sync::atomic::Ordering::Acquire),
            "group_reaped latch must be set after the first kill"
        );

        let second = unix_pty::kill_pgid_once(pid, &group_reaped);
        assert!(
            !second,
            "second kill_pgid_once must be a no-op (prevents PGID reuse mis-kill)"
        );

        mgr.close_all();
    }

    /// TEST 4 — `wait_and_drain` must wake promptly on fast output without losing a wakeup.
    #[tokio::test]
    async fn pty_wait_and_drain_wakes_promptly_on_fast_output_without_lost_wakeup() {
        let dir = tempdir().unwrap();
        let mgr = PtyManager::new();
        let (_tx, mut cancel_rx) = watch::channel(false);

        let started = Instant::now();
        let out = mgr
            .execute(
                "software-lead",
                "main",
                &json!({
                    "action": "start",
                    "command": "echo FAST_WAKE_MARKER",
                    "wait_ms": 5000
                }),
                dir.path(),
                None,
                &mut cancel_rx,
            )
            .await;
        let elapsed = started.elapsed();

        assert!(out.ok, "pty start failed: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        assert!(
            parsed["output"]
                .as_str()
                .unwrap()
                .contains("FAST_WAKE_MARKER"),
            "expected FAST_WAKE_MARKER in output, got: {}",
            out.content
        );
        assert_eq!(
            parsed["running"], false,
            "one-shot command must have exited"
        );
        assert!(
            elapsed < Duration::from_millis(1500),
            "wait_and_drain must not block until the 5s deadline (lost wakeup); took {elapsed:?}"
        );
    }
}
