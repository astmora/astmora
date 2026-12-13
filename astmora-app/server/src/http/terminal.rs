//! Native workbench interactive PTY terminal sessions over WebSocket & REST:
//! - `GET    /api/terminal/sessions?agent=<id>`
//! - `DELETE /api/terminal/sessions/{term_id}?agent=<id>`
//! - `GET    /api/terminal/ws?agent=<id>&term=<term_id>&title=...&cols=80&rows=24[&restart=1]`

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Extension, Path as AxumPath, Query, State,
    },
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use super::AppState;

const SCROLLBACK_LIMIT: usize = 64 * 1024;
const MAX_SESSIONS_PER_AGENT: usize = 6;
const MAX_SESSIONS_TOTAL: usize = 24;
const DEFAULT_COLS: u16 = 80;
const DEFAULT_ROWS: u16 = 24;

#[derive(Clone, Debug)]
enum TermEvent {
    Output(Vec<u8>),
    Exit(Option<i32>),
}

struct SessionRuntimeState {
    alive: bool,
    exit_code: Option<i32>,
    scrollback: VecDeque<u8>,
}

struct TerminalSession {
    id: String,
    agent_id: String,
    title: String,
    cwd: PathBuf,
    shell: String,
    runtime: Arc<Mutex<SessionRuntimeState>>,
    tx: broadcast::Sender<TermEvent>,
    backend: PtyBackend,
}

impl TerminalSession {
    fn snapshot(&self) -> (bool, Option<i32>, Vec<u8>, broadcast::Receiver<TermEvent>) {
        // Subscribe before reading scrollback under the runtime lock so live output
        // produced right around attach is never lost.
        let rx = self.tx.subscribe();
        let guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let scrollback: Vec<u8> = guard.scrollback.iter().copied().collect();
        (guard.alive, guard.exit_code, scrollback, rx)
    }

    fn summary(&self) -> TerminalSessionView {
        let guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        TerminalSessionView {
            id: self.id.clone(),
            title: self.title.clone(),
            cwd: self.cwd.to_string_lossy().into_owned(),
            alive: guard.alive,
            exit_code: guard.exit_code,
        }
    }

    fn is_alive(&self) -> bool {
        self.runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .alive
    }

    fn write_input(&self, data: &[u8]) {
        if data.is_empty() || !self.is_alive() {
            return;
        }
        self.backend.write_input(data);
    }

    fn resize(&self, cols: u16, rows: u16) {
        if !self.is_alive() {
            return;
        }
        self.backend.resize(clamp_cols(cols), clamp_rows(rows));
    }

    fn kill(&self) {
        {
            let mut guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            guard.alive = false;
        }
        self.backend.kill();
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.backend.kill();
    }
}

type SessionMap = Mutex<HashMap<(String, String), Arc<TerminalSession>>>;

static ACTIVE_TERMINAL_HUBS: OnceLock<Mutex<Vec<Weak<SessionMap>>>> = OnceLock::new();

fn register_hub(sessions: &Arc<SessionMap>) {
    let hubs = ACTIVE_TERMINAL_HUBS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = hubs.lock() {
        guard.retain(|w| w.strong_count() > 0);
        guard.push(Arc::downgrade(sessions));
    }
}

/// Kill every interactive workbench PTY session across all active `TerminalHub` instances.
/// Called during server shutdown so no interactive shells linger after daemon exit.
pub fn shutdown_all_terminals() {
    let maps: Vec<Arc<SessionMap>> = {
        let Some(hubs) = ACTIVE_TERMINAL_HUBS.get() else {
            return;
        };
        let Ok(mut guard) = hubs.lock() else {
            return;
        };
        guard.retain(|w| w.strong_count() > 0);
        guard.iter().filter_map(Weak::upgrade).collect()
    };
    for map in maps {
        let drained: Vec<Arc<TerminalSession>> = {
            let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, s)| s).collect()
        };
        for session in drained {
            session.kill();
        }
    }
}

#[derive(Clone)]
pub struct TerminalHub {
    sessions: Arc<SessionMap>,
}

impl Default for TerminalHub {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalHub {
    pub fn new() -> Self {
        let sessions = Arc::new(Mutex::new(HashMap::new()));
        register_hub(&sessions);
        Self { sessions }
    }

    pub fn list_for_agent(&self, agent_id: &str) -> Vec<TerminalSessionView> {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<TerminalSessionView> = guard
            .values()
            .filter(|s| s.agent_id == agent_id)
            .map(|s| s.summary())
            .collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        items
    }

    pub fn remove_session(&self, agent_id: &str, term_id: &str) -> bool {
        let removed = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&(agent_id.to_owned(), term_id.to_owned()))
        };
        if let Some(session) = removed {
            session.kill();
            true
        } else {
            false
        }
    }

    fn get_or_spawn(
        &self,
        agent_id: &str,
        term_id: &str,
        title: &str,
        cwd: PathBuf,
        cols: u16,
        rows: u16,
        force_restart: bool,
    ) -> Result<Arc<TerminalSession>, String> {
        let key = (agent_id.to_owned(), term_id.to_owned());
        let existing_to_kill = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.get(&key) {
                if !force_restart && existing.is_alive() {
                    return Ok(Arc::clone(existing));
                }
                guard.remove(&key)
            } else {
                let agent_count = guard.values().filter(|s| s.agent_id == agent_id).count();
                if agent_count >= MAX_SESSIONS_PER_AGENT {
                    return Err(format!(
                        "当前智能体最多同时保留 {MAX_SESSIONS_PER_AGENT} 个终端"
                    ));
                }
                if guard.len() >= MAX_SESSIONS_TOTAL {
                    return Err(format!(
                        "服务端最多同时保留 {MAX_SESSIONS_TOTAL} 个终端会话"
                    ));
                }
                None
            }
        };

        if let Some(old) = existing_to_kill {
            old.kill();
        }

        let session = spawn_terminal_session(
            agent_id.to_owned(),
            term_id.to_owned(),
            title.to_owned(),
            cwd,
            clamp_cols(cols),
            clamp_rows(rows),
        )?;

        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(raced) = guard.insert(key, Arc::clone(&session)) {
            raced.kill();
        }
        Ok(session)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TerminalSessionView {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub alive: bool,
    #[serde(rename = "exitCode")]
    pub exit_code: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AgentQuery {
    #[serde(default)]
    pub agent: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TerminalWsQuery {
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub term: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
    #[serde(default)]
    pub restart: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientWsMessage {
    Input {
        data: String,
    },
    Resize {
        cols: f64,
        rows: f64,
    },
    Restart {
        #[serde(default)]
        cols: Option<f64>,
        #[serde(default)]
        rows: Option<f64>,
    },
    Ping,
}

fn valid_terminal_id(raw: Option<&str>, fallback: &str) -> String {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback.to_owned();
    };
    if s.len() > 80
        || s.contains("..")
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return fallback.to_owned();
    }
    s.to_owned()
}

fn clamp_cols(cols: u16) -> u16 {
    cols.clamp(20, 400)
}

fn clamp_rows(rows: u16) -> u16 {
    rows.clamp(6, 200)
}

fn resolve_agent_cwd(state: &AppState, agent_id: &str) -> PathBuf {
    let fallback = if state.workspace_root.is_dir() {
        state.workspace_root.clone()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    };
    let Ok(agent) = state.runtime.agents().get(agent_id) else {
        return fallback;
    };
    let candidate = agent.workspace.as_deref().map(str::trim).unwrap_or("");
    if candidate.is_empty() {
        return fallback;
    }
    let path = Path::new(candidate);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        state.workspace_root.join(path)
    };
    if resolved.is_dir() {
        resolved
    } else {
        fallback
    }
}

fn no_store_json(value: Value) -> Response {
    let mut resp = (StatusCode::OK, Json(value)).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

pub async fn list_sessions(
    Extension(hub): Extension<TerminalHub>,
    Query(query): Query<AgentQuery>,
) -> Response {
    let agent_id = valid_terminal_id(query.agent.as_deref(), "default");
    let sessions = hub.list_for_agent(&agent_id);
    no_store_json(json!({ "sessions": sessions }))
}

pub async fn delete_session(
    Extension(hub): Extension<TerminalHub>,
    AxumPath(term_id): AxumPath<String>,
    Query(query): Query<AgentQuery>,
) -> Response {
    let agent_id = valid_terminal_id(query.agent.as_deref(), "default");
    let clean_term = valid_terminal_id(Some(&term_id), "");
    let removed = if clean_term.is_empty() {
        false
    } else {
        hub.remove_session(&agent_id, &clean_term)
    };
    no_store_json(json!({ "ok": true, "removed": removed }))
}

pub async fn terminal_ws(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Extension(hub): Extension<TerminalHub>,
    Query(query): Query<TerminalWsQuery>,
) -> Response {
    let agent_id = valid_terminal_id(query.agent.as_deref(), "default");
    let term_id = valid_terminal_id(query.term.as_deref(), "term-1");
    let title: String = query
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(40).collect())
        .unwrap_or_else(|| term_id.clone());
    let cols = clamp_cols(query.cols.unwrap_or(DEFAULT_COLS));
    let rows = clamp_rows(query.rows.unwrap_or(DEFAULT_ROWS));
    let force_restart = matches!(
        query.restart.as_deref().map(str::trim),
        Some("1" | "true" | "yes")
    );
    let cwd = resolve_agent_cwd(&state, &agent_id);

    ws.on_upgrade(move |socket| {
        handle_terminal_socket(
            socket,
            hub,
            agent_id,
            term_id,
            title,
            cwd,
            cols,
            rows,
            force_restart,
        )
    })
}

async fn send_json_frame(socket: &mut WebSocket, payload: Value) -> bool {
    socket
        .send(Message::Text(payload.to_string().into()))
        .await
        .is_ok()
}

async fn attach_session_to_socket(
    socket: &mut WebSocket,
    session: &Arc<TerminalSession>,
    cols: u16,
    rows: u16,
) -> Option<broadcast::Receiver<TermEvent>> {
    session.resize(cols, rows);
    let (alive, exit_code, scrollback, rx) = session.snapshot();
    let ready = json!({
        "type": "ready",
        "termId": session.id,
        "agentId": session.agent_id,
        "cwd": session.cwd.to_string_lossy(),
        "shell": session.shell,
        "alive": alive,
        "exitCode": exit_code,
    });
    if !send_json_frame(socket, ready).await {
        return None;
    }
    if !scrollback.is_empty()
        && socket.send(Message::Binary(scrollback.into())).await.is_err()
    {
        return None;
    }
    if !alive && !send_json_frame(socket, json!({ "type": "exit", "code": exit_code })).await {
        return None;
    }
    Some(rx)
}

#[allow(clippy::too_many_arguments)]
async fn handle_terminal_socket(
    mut socket: WebSocket,
    hub: TerminalHub,
    agent_id: String,
    term_id: String,
    title: String,
    cwd: PathBuf,
    mut cols: u16,
    mut rows: u16,
    force_restart: bool,
) {
    let mut session = match hub.get_or_spawn(
        &agent_id,
        &term_id,
        &title,
        cwd.clone(),
        cols,
        rows,
        force_restart,
    ) {
        Ok(s) => s,
        Err(err) => {
            let _ = send_json_frame(&mut socket, json!({ "type": "error", "message": err })).await;
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
    };

    let Some(mut rx) = attach_session_to_socket(&mut socket, &session, cols, rows).await else {
        return;
    };

    loop {
        tokio::select! {
            evt = rx.recv() => {
                match evt {
                    Ok(TermEvent::Output(bytes)) => {
                        if socket.send(Message::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    Ok(TermEvent::Exit(code)) => {
                        if !send_json_frame(&mut socket, json!({ "type": "exit", "code": code })).await {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                let Some(Ok(frame)) = incoming else {
                    break;
                };
                match frame {
                    Message::Binary(bytes) => {
                        session.write_input(&bytes);
                    }
                    Message::Text(text) => {
                        let Ok(cmd) = serde_json::from_str::<ClientWsMessage>(text.as_str()) else {
                            continue;
                        };
                        match cmd {
                            ClientWsMessage::Input { data } => {
                                session.write_input(data.as_bytes());
                            }
                            ClientWsMessage::Resize { cols: c, rows: r } => {
                                if c.is_finite() && r.is_finite() {
                                    cols = clamp_cols(c.round().clamp(1.0, u16::MAX as f64) as u16);
                                    rows = clamp_rows(r.round().clamp(1.0, u16::MAX as f64) as u16);
                                    session.resize(cols, rows);
                                }
                            }
                            ClientWsMessage::Restart { cols: c, rows: r } => {
                                if let Some(v) = c.filter(|v| v.is_finite()) {
                                    cols = clamp_cols(v.round().clamp(1.0, u16::MAX as f64) as u16);
                                }
                                if let Some(v) = r.filter(|v| v.is_finite()) {
                                    rows = clamp_rows(v.round().clamp(1.0, u16::MAX as f64) as u16);
                                }
                                match hub.get_or_spawn(
                                    &agent_id,
                                    &term_id,
                                    &title,
                                    cwd.clone(),
                                    cols,
                                    rows,
                                    true,
                                ) {
                                    Ok(next) => {
                                        session = next;
                                        let Some(next_rx) = attach_session_to_socket(
                                            &mut socket,
                                            &session,
                                            cols,
                                            rows,
                                        )
                                        .await
                                        else {
                                            break;
                                        };
                                        rx = next_rx;
                                    }
                                    Err(err) => {
                                        if !send_json_frame(
                                            &mut socket,
                                            json!({ "type": "error", "message": err }),
                                        )
                                        .await
                                        {
                                            break;
                                        }
                                    }
                                }
                            }
                            ClientWsMessage::Ping => {
                                if !send_json_frame(&mut socket, json!({ "type": "pong" })).await {
                                    break;
                                }
                            }
                        }
                    }
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => {}
                }
            }
        }
    }
}

fn sanitized_env() -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| !k.starts_with("ASTMORA_"))
        .collect();
    env.retain(|(k, _)| k != "TERM" && k != "COLORTERM");
    env.push(("TERM".to_owned(), "xterm-256color".to_owned()));
    env.push(("COLORTERM".to_owned(), "truecolor".to_owned()));
    env
}

fn append_scrollback(state: &mut SessionRuntimeState, chunk: &[u8]) {
    state.scrollback.extend(chunk);
    while state.scrollback.len() > SCROLLBACK_LIMIT {
        let excess = state.scrollback.len() - SCROLLBACK_LIMIT;
        state.scrollback.drain(..excess);
    }
}

#[cfg(unix)]
struct PtyBackend {
    master_write: Mutex<Option<std::os::fd::OwnedFd>>,
    child_pid: i32,
}

#[cfg(unix)]
impl PtyBackend {
    fn write_input(&self, data: &[u8]) {
        use std::os::fd::AsRawFd;
        let guard = self.master_write.lock().unwrap_or_else(|e| e.into_inner());
        let Some(fd) = guard.as_ref() else {
            return;
        };
        let raw_fd = fd.as_raw_fd();
        let mut offset = 0usize;
        while offset < data.len() {
            let written = unsafe {
                libc::write(
                    raw_fd,
                    data[offset..].as_ptr().cast::<libc::c_void>(),
                    data.len() - offset,
                )
            };
            if written > 0 {
                offset += written as usize;
            } else if written < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            } else {
                break;
            }
        }
    }

    fn resize(&self, cols: u16, rows: u16) {
        use std::os::fd::AsRawFd;
        let guard = self.master_write.lock().unwrap_or_else(|e| e.into_inner());
        let Some(fd) = guard.as_ref() else {
            return;
        };
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe {
            libc::ioctl(fd.as_raw_fd(), libc::TIOCSWINSZ, &size);
        }
    }

    fn kill(&self) {
        if let Ok(mut guard) = self.master_write.lock() {
            guard.take();
        }
        if self.child_pid > 0 {
            unsafe {
                libc::kill(-self.child_pid, libc::SIGHUP);
                libc::kill(-self.child_pid, libc::SIGKILL);
                libc::kill(self.child_pid, libc::SIGKILL);
            }
        }
    }
}

#[cfg(unix)]
fn pick_unix_shell() -> String {
    if let Ok(env_shell) = std::env::var("SHELL") {
        let trimmed = env_shell.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_file() {
            return trimmed.to_owned();
        }
    }
    if Path::new("/bin/bash").is_file() {
        return "/bin/bash".to_owned();
    }
    "/bin/sh".to_owned()
}

#[cfg(unix)]
fn spawn_terminal_session(
    agent_id: String,
    term_id: String,
    title: String,
    cwd: PathBuf,
    cols: u16,
    rows: u16,
) -> Result<Arc<TerminalSession>, String> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;

    let shell_path = pick_unix_shell();
    let shell_name = Path::new(&shell_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("sh")
        .to_owned();
    let runtime = Arc::new(Mutex::new(SessionRuntimeState {
        alive: true,
        exit_code: None,
        scrollback: VecDeque::with_capacity(4096),
    }));
    let (tx, _) = broadcast::channel::<TermEvent>(256);

    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(OwnedFd, i32), String>>(1);
    let rt_clone = Arc::clone(&runtime);
    let tx_clone = tx.clone();
    let cwd_clone = cwd.clone();
    let shell_clone = shell_path.clone();
    let thread_name = format!("astmora-pty-{}", term_id.chars().take(24).collect::<String>());

    std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let mut master_raw: libc::c_int = -1;
            let mut slave_raw: libc::c_int = -1;
            let winsize = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            let opened = unsafe {
                libc::openpty(
                    &mut master_raw,
                    &mut slave_raw,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &winsize,
                )
            };
            if opened != 0 {
                let err = format!("打开 PTY 失败: {}", std::io::Error::last_os_error());
                let _ = ready_tx.send(Err(err));
                return;
            }
            unsafe {
                libc::fcntl(master_raw, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            let master_read = unsafe { OwnedFd::from_raw_fd(master_raw) };
            let slave_stdin = unsafe { OwnedFd::from_raw_fd(slave_raw) };

            let master_write_raw = unsafe { libc::dup(master_read.as_raw_fd()) };
            if master_write_raw < 0 {
                let err = format!("复制 PTY 写句柄失败: {}", std::io::Error::last_os_error());
                let _ = ready_tx.send(Err(err));
                return;
            }
            unsafe {
                libc::fcntl(master_write_raw, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            let master_write = unsafe { OwnedFd::from_raw_fd(master_write_raw) };

            let slave_stdout_raw = unsafe { libc::dup(slave_stdin.as_raw_fd()) };
            let slave_stderr_raw = unsafe { libc::dup(slave_stdin.as_raw_fd()) };
            if slave_stdout_raw < 0 || slave_stderr_raw < 0 {
                if slave_stdout_raw >= 0 {
                    unsafe {
                        libc::close(slave_stdout_raw);
                    }
                }
                if slave_stderr_raw >= 0 {
                    unsafe {
                        libc::close(slave_stderr_raw);
                    }
                }
                let err = format!("复制 PTY 从端句柄失败: {}", std::io::Error::last_os_error());
                let _ = ready_tx.send(Err(err));
                return;
            }
            let slave_stdout = unsafe { OwnedFd::from_raw_fd(slave_stdout_raw) };
            let slave_stderr = unsafe { OwnedFd::from_raw_fd(slave_stderr_raw) };

            let mut cmd = Command::new(&shell_clone);
            cmd.env_clear()
                .envs(sanitized_env())
                .current_dir(&cwd_clone)
                .stdin(Stdio::from(slave_stdin))
                .stdout(Stdio::from(slave_stdout))
                .stderr(Stdio::from(slave_stderr));

            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    #[cfg(target_os = "linux")]
                    {
                        let _ = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGHUP, 0, 0, 0);
                    }
                    Ok(())
                });
            }

            let mut child = match cmd.spawn() {
                Ok(child) => child,
                Err(err) => {
                    let _ = ready_tx.send(Err(format!("启动终端 Shell 失败: {err}")));
                    return;
                }
            };
            // Drop `cmd` immediately so parent closes its copies of slave fds.
            drop(cmd);

            let child_pid = child.id() as i32;
            if ready_tx.send(Ok((master_write, child_pid))).is_err() {
                unsafe {
                    libc::kill(-child_pid, libc::SIGKILL);
                }
                let _ = child.wait();
                return;
            }

            let mut buf = [0u8; 4096];
            loop {
                let n = unsafe {
                    libc::read(
                        master_read.as_raw_fd(),
                        buf.as_mut_ptr().cast::<libc::c_void>(),
                        buf.len(),
                    )
                };
                if n > 0 {
                    let chunk = &buf[..n as usize];
                    {
                        let mut guard = rt_clone.lock().unwrap_or_else(|e| e.into_inner());
                        append_scrollback(&mut guard, chunk);
                    }
                    let _ = tx_clone.send(TermEvent::Output(chunk.to_vec()));
                } else if n == 0 {
                    break;
                } else {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    // EIO on Linux/macOS indicates all slave fds closed (shell exited).
                    break;
                }
            }

            let exit_code = child.wait().ok().and_then(|status| status.code());
            {
                let mut guard = rt_clone.lock().unwrap_or_else(|e| e.into_inner());
                guard.alive = false;
                guard.exit_code = exit_code;
            }
            let _ = tx_clone.send(TermEvent::Exit(exit_code));
        })
        .map_err(|e| format!("创建 PTY 读取线程失败: {e}"))?;

    let (master_write, child_pid) = ready_rx
        .recv()
        .map_err(|_| "PTY 线程意外退出".to_owned())??;

    Ok(Arc::new(TerminalSession {
        id: term_id,
        agent_id,
        title,
        cwd,
        shell: shell_name,
        runtime,
        tx,
        backend: PtyBackend {
            master_write: Mutex::new(Some(master_write)),
            child_pid,
        },
    }))
}

#[cfg(not(unix))]
struct PtyBackend {
    stdin: Mutex<Option<std::process::ChildStdin>>,
    child: Arc<Mutex<Option<std::process::Child>>>,
}

#[cfg(not(unix))]
impl PtyBackend {
    fn write_input(&self, data: &[u8]) {
        use std::io::Write;
        if let Ok(mut guard) = self.stdin.lock() {
            if let Some(stdin) = guard.as_mut() {
                let _ = stdin.write_all(data);
                let _ = stdin.flush();
            }
        }
    }

    fn resize(&self, _cols: u16, _rows: u16) {}

    fn kill(&self) {
        if let Ok(mut guard) = self.stdin.lock() {
            guard.take();
        }
        if let Ok(mut guard) = self.child.lock() {
            if let Some(child) = guard.as_mut() {
                let _ = child.kill();
            }
        }
    }
}

#[cfg(not(unix))]
fn spawn_terminal_session(
    agent_id: String,
    term_id: String,
    title: String,
    cwd: PathBuf,
    _cols: u16,
    _rows: u16,
) -> Result<Arc<TerminalSession>, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let shell_path = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_owned());
    let shell_name = Path::new(&shell_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("cmd.exe")
        .to_owned();
    let mut cmd = Command::new(&shell_path);
    cmd.env_clear()
        .envs(sanitized_env())
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动终端 Shell 失败: {e}"))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let runtime = Arc::new(Mutex::new(SessionRuntimeState {
        alive: true,
        exit_code: None,
        scrollback: VecDeque::with_capacity(4096),
    }));
    let (tx, _) = broadcast::channel::<TermEvent>(256);
    let child_arc = Arc::new(Mutex::new(Some(child)));

    if let Some(mut out) = stdout {
        let rt_clone = Arc::clone(&runtime);
        let tx_clone = tx.clone();
        let child_wait = Arc::clone(&child_arc);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let chunk = &buf[..n];
                {
                    let mut guard = rt_clone.lock().unwrap_or_else(|e| e.into_inner());
                    append_scrollback(&mut guard, chunk);
                }
                let _ = tx_clone.send(TermEvent::Output(chunk.to_vec()));
            }
            let exit_code = child_wait
                .lock()
                .ok()
                .and_then(|mut g| g.as_mut().and_then(|c| c.wait().ok()))
                .and_then(|s| s.code());
            {
                let mut guard = rt_clone.lock().unwrap_or_else(|e| e.into_inner());
                guard.alive = false;
                guard.exit_code = exit_code;
            }
            let _ = tx_clone.send(TermEvent::Exit(exit_code));
        });
    }
    if let Some(mut err_stream) = stderr {
        let rt_clone = Arc::clone(&runtime);
        let tx_clone = tx.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = err_stream.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let chunk = &buf[..n];
                {
                    let mut guard = rt_clone.lock().unwrap_or_else(|e| e.into_inner());
                    append_scrollback(&mut guard, chunk);
                }
                let _ = tx_clone.send(TermEvent::Output(chunk.to_vec()));
            }
        });
    }

    Ok(Arc::new(TerminalSession {
        id: term_id,
        agent_id,
        title,
        cwd,
        shell: shell_name,
        runtime,
        tx,
        backend: PtyBackend {
            stdin: Mutex::new(stdin),
            child: child_arc,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_terminal_id_rejects_traversal_and_special_chars() {
        assert_eq!(valid_terminal_id(Some("term-1"), "fallback"), "term-1");
        assert_eq!(valid_terminal_id(Some("agent_01:main"), "fallback"), "agent_01:main");
        assert_eq!(valid_terminal_id(Some("../escape"), "fallback"), "fallback");
        assert_eq!(valid_terminal_id(Some("bad/slash"), "fallback"), "fallback");
        assert_eq!(valid_terminal_id(Some("   "), "fallback"), "fallback");
        assert_eq!(valid_terminal_id(None, "fallback"), "fallback");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_pty_session_runs_command_resizes_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let hub = TerminalHub::new();
        let session = hub
            .get_or_spawn(
                "proj-astmora",
                "term-1",
                "终端 1",
                dir.path().to_path_buf(),
                90,
                30,
                false,
            )
            .expect("spawn pty session");

        let (alive, _, _, mut rx) = session.snapshot();
        assert!(alive);
        assert_eq!(hub.list_for_agent("proj-astmora").len(), 1);

        session.resize(120, 40);
        session.write_input(b"echo ASTMORA_TERMINAL_NATIVE_OK\n");

        let mut collected = String::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(4);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await {
                Ok(Ok(TermEvent::Output(bytes))) => {
                    collected.push_str(&String::from_utf8_lossy(&bytes));
                    if collected.contains("ASTMORA_TERMINAL_NATIVE_OK") {
                        break;
                    }
                }
                Ok(Ok(TermEvent::Exit(_))) | Ok(Err(broadcast::error::RecvError::Closed)) => break,
                _ => {}
            }
        }
        assert!(
            collected.contains("ASTMORA_TERMINAL_NATIVE_OK"),
            "expected echoed token from live PTY, got: {collected:?}"
        );

        assert!(hub.remove_session("proj-astmora", "term-1"));
        assert!(hub.list_for_agent("proj-astmora").is_empty());
        assert!(!hub.remove_session("proj-astmora", "term-1"));
    }
}
