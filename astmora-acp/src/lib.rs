mod cancel;
mod child_env;
pub mod catalog;
mod hands_host;
mod claude_cli;
mod codex_cli;
pub mod error;
mod protocol;
mod session;
mod terminal;
pub mod types;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};

use tokio::sync::{mpsc, watch, Mutex as AsyncMutex};

use crate::{cancel::is_cancelled, error::AcpError};

pub use catalog::{resolve_codex_acp_bin, AcpCatalog};
pub use error::AcpError as Error;
pub use types::{
    AcpAgentInfo, AcpAgentSpec, AcpEvent, AcpMcpServer, AcpMcpTransport, AcpOptionItem,
    AcpPromptBlock, AcpTransport, AcpTurnOutcome, AcpTurnRequest, AcpUsage,
};

use claude_cli::{discover_claude_cli_capabilities, run_claude_stream_json_turn};
use codex_cli::{discover_codex_cli_capabilities, run_codex_exec_json_turn};
use session::LiveAcpSession;
use types::CachedAgentCapabilities;

/// Build a cross-platform `tokio::process::Command` that safely unwraps Windows npm `.cmd`/`.bat`
/// shims into direct binary/Node invocations when possible, falls back to `cmd.exe /C`, and hides
/// console popups (`CREATE_NO_WINDOW`).
pub(crate) fn spawn_command(program: &Path) -> tokio::process::Command {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let is_batch = program
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
        let mut cmd = if is_batch {
            if let Some((exe, prefix_args)) = std::fs::read_to_string(program)
                .ok()
                .and_then(|raw| catalog::unwrap_windows_npm_cmd_shim(program, &raw))
            {
                let mut c = tokio::process::Command::new(exe);
                c.args(prefix_args);
                c
            } else {
                let mut c = tokio::process::Command::new("cmd.exe");
                c.arg("/C").arg(program);
                c
            }
        } else {
            tokio::process::Command::new(program)
        };
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(not(windows))]
    {
        tokio::process::Command::new(program)
    }
}

const DEFAULT_IDLE_TTL: Duration = Duration::from_secs(20 * 60);
const REAPER_INTERVAL: Duration = Duration::from_secs(60);
const PROBE_COOLDOWN: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct PoolKey {
    agent_id: String,
    window_id: String,
    acp_agent: String,
}

type SessionSlot = Arc<AsyncMutex<Option<LiveAcpSession>>>;

#[derive(Clone)]
pub struct AcpRuntime {
    catalog: Arc<StdMutex<AcpCatalog>>,
    auto_refresh: bool,
    sessions: Arc<StdMutex<HashMap<PoolKey, SessionSlot>>>,
    capabilities: Arc<StdMutex<HashMap<String, CachedAgentCapabilities>>>,
    probe_locks: Arc<StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
    probed_at: Arc<StdMutex<HashMap<String, Instant>>>,
    idle_ttl: Duration,
}

impl Default for AcpRuntime {
    fn default() -> Self {
        Self::from_env()
    }
}

impl AcpRuntime {
    pub fn new(catalog: AcpCatalog) -> Self {
        Self::with_catalog(catalog, false)
    }

    pub fn from_env() -> Self {
        Self::with_catalog(AcpCatalog::from_env(), true)
    }

    fn with_catalog(catalog: AcpCatalog, auto_refresh: bool) -> Self {
        Self {
            catalog: Arc::new(StdMutex::new(catalog)),
            auto_refresh,
            sessions: Arc::new(StdMutex::new(HashMap::new())),
            capabilities: Arc::new(StdMutex::new(HashMap::new())),
            probe_locks: Arc::new(StdMutex::new(HashMap::new())),
            probed_at: Arc::new(StdMutex::new(HashMap::new())),
            idle_ttl: DEFAULT_IDLE_TTL,
        }
    }

    /// Re-scan PATH and common install locations when backed by an environment catalog.
    /// Returns `true` when any ACP binary availability changed.
    pub fn refresh_catalog(&self) -> bool {
        if !self.auto_refresh {
            return false;
        }
        let next = AcpCatalog::from_env();
        let mut guard = self.catalog.lock().unwrap_or_else(|e| e.into_inner());
        let changed = guard.signature() != next.signature();
        *guard = next;
        changed
    }

    fn lookup_spec(&self, id: &str) -> Option<AcpAgentSpec> {
        self.catalog
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    fn lookup_info(&self, id: &str) -> Option<AcpAgentInfo> {
        self.catalog
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(AcpAgentSpec::info)
    }

    fn list_catalog_info(&self) -> Vec<AcpAgentInfo> {
        self.catalog
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list()
    }

    pub fn with_idle_ttl(mut self, ttl: Duration) -> Self {
        self.idle_ttl = ttl;
        self
    }

    /// Spawn a background task that periodically reaps idle ACP subprocesses even when
    /// no new turns arrive.
    pub fn spawn_idle_reaper(&self) -> tokio::task::JoinHandle<()> {
        let runtime = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(REAPER_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                runtime.evict_idle().await;
            }
        })
    }

    pub fn list_agents(&self) -> Vec<AcpAgentInfo> {
        let caps = self
            .capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.list_catalog_info()
            .into_iter()
            .map(|mut info| {
                if let Some(cached) = caps.get(&info.id) {
                    apply_cached_caps(&mut info, cached);
                }
                info
            })
            .collect()
    }

    pub fn get_agent(&self, id: &str) -> Option<AcpAgentInfo> {
        let mut info = self.lookup_info(id)?;
        let caps = self.capabilities.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = caps.get(&info.id) {
            apply_cached_caps(&mut info, cached);
        }
        Some(info)
    }

    fn remember_capabilities(&self, acp_agent: &str, caps: CachedAgentCapabilities) {
        let mut guard = self.capabilities.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(acp_agent.to_owned()).or_default();
        if !caps.modes.is_empty() {
            entry.modes = caps.modes;
        }
        if !caps.session_modes.is_empty() {
            entry.session_modes = caps.session_modes;
        }
        if caps.permission_config_id.is_some() {
            entry.permission_config_id = caps.permission_config_id;
        }
        if !caps.permission_modes.is_empty() {
            entry.permission_modes = caps.permission_modes;
        }
        if !caps.models.is_empty() {
            entry.models = caps.models;
        }
        if caps.current_mode.is_some() {
            entry.current_mode = caps.current_mode;
        }
        if caps.current_session_mode.is_some() {
            entry.current_session_mode = caps.current_session_mode;
        }
        if caps.current_permission_mode.is_some() {
            entry.current_permission_mode = caps.current_permission_mode;
        }
        if caps.current_model.is_some() {
            entry.current_model = caps.current_model;
        }
    }

    /// On-demand probe to discover an ACP provider's modes & models before the first turn.
    pub async fn probe_agent(&self, acp_agent: &str, cwd: &Path) -> Option<AcpAgentInfo> {
        let mut spec = self.lookup_spec(acp_agent)?;
        if !spec.program.as_ref().is_some_and(|path| path.is_file()) && self.refresh_catalog() {
            spec = self.lookup_spec(acp_agent)?;
        }
        let Some(program) = spec.program.as_ref() else {
            return self.get_agent(&spec.id);
        };

        if self
            .get_agent(&spec.id)
            .is_some_and(|info| !info.models.is_empty())
        {
            return self.get_agent(&spec.id);
        }

        let probe_lock = {
            let mut locks = self.probe_locks.lock().unwrap_or_else(|e| e.into_inner());
            locks
                .entry(spec.id.clone())
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        let _guard = probe_lock.lock().await;

        if self
            .get_agent(&spec.id)
            .is_some_and(|info| !info.models.is_empty())
        {
            return self.get_agent(&spec.id);
        }
        {
            let times = self.probed_at.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(last) = times.get(&spec.id) {
                if last.elapsed() < PROBE_COOLDOWN {
                    return self.get_agent(&spec.id);
                }
            }
        }

        match spec.transport {
            AcpTransport::ClaudeStreamJson => {
                let caps = discover_claude_cli_capabilities();
                self.remember_capabilities(&spec.id, caps);
            }
            AcpTransport::CodexExecJson => {
                let caps = discover_codex_cli_capabilities();
                self.remember_capabilities(&spec.id, caps);
            }
            AcpTransport::AcpStdio => {
                let effective_cwd = if cwd.is_dir() {
                    cwd.to_path_buf()
                } else {
                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                };
                let effective_env = catalog::effective_agent_env(&spec);
                let timeout = spec.handshake_timeout.min(PROBE_TIMEOUT);
                match LiveAcpSession::open(
                    program,
                    &spec.args,
                    &effective_env,
                    timeout,
                    &effective_cwd,
                    None,
                    false,
                    false,
                    false,
                    &[],
                    &[],
                    None,
                )
                .await
                {
                    Ok(mut live) => {
                        self.remember_capabilities(&spec.id, live.discovered_caps.clone());
                        live.close().await;
                    }
                    Err(error) => {
                        tracing::debug!(acp_agent = %spec.id, %error, "acp capability probe skipped");
                    }
                }
            }
        }

        self.probed_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(spec.id.clone(), Instant::now());
        self.get_agent(&spec.id)
    }

    /// Clear recent probe cooldowns so an explicit user refresh retries ACP capability discovery.
    pub fn clear_probe_cooldown(&self) {
        self.refresh_catalog();
        self.probed_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn slot_for(&self, key: PoolKey) -> SessionSlot {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(key)
            .or_insert_with(|| Arc::new(AsyncMutex::new(None)))
            .clone()
    }

    /// Return the number of pooled ACP session slots currently holding a live subprocess.
    pub fn active_pool_count(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Close every live ACP subprocess belonging to `(agent_id, window_id)`.
    pub async fn close_window(&self, agent_id: &str, window_id: &str) {
        let slots = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<PoolKey> = guard
                .keys()
                .filter(|key| key.agent_id == agent_id && key.window_id == window_id)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|key| guard.remove(&key))
                .collect::<Vec<_>>()
        };
        for slot in slots {
            let mut guard = slot.lock().await;
            if let Some(mut live) = guard.take() {
                live.close().await;
            }
        }
    }

    /// Gracefully close every pooled ACP subprocess (used on server shutdown).
    pub async fn close_all(&self) {
        let slots: Vec<SessionSlot> = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, slot)| slot).collect()
        };
        for slot in slots {
            let mut guard = slot.lock().await;
            if let Some(mut live) = guard.take() {
                live.close().await;
            }
        }
    }

    /// Close idle sessions that have not been touched within `idle_ttl`.
    pub async fn evict_idle(&self) {
        let entries = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<Vec<_>>()
        };
        let now = Instant::now();
        for (key, slot) in entries {
            let Ok(mut guard) = slot.try_lock() else {
                continue;
            };
            let expired = guard
                .as_ref()
                .is_some_and(|live| now.saturating_duration_since(live.last_used) >= self.idle_ttl);
            if expired {
                if let Some(mut live) = guard.take() {
                    live.close().await;
                }
                let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                map.remove(&key);
            }
        }
    }

    pub async fn run_turn(
        &self,
        request: AcpTurnRequest,
        events: Option<mpsc::UnboundedSender<AcpEvent>>,
        mut cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<AcpTurnOutcome, AcpError> {
        self.evict_idle().await;

        let mut spec = self
            .lookup_spec(&request.acp_agent)
            .ok_or_else(|| AcpError::UnknownAgent(request.acp_agent.clone()))?;
        if !spec.program.as_ref().is_some_and(|path| path.is_file()) && self.refresh_catalog() {
            spec = self
                .lookup_spec(&request.acp_agent)
                .ok_or_else(|| AcpError::UnknownAgent(request.acp_agent.clone()))?;
        }
        let program = spec
            .program
            .clone()
            .filter(|path| path.is_file())
            .ok_or_else(|| AcpError::Unavailable(spec.id.clone()))?;
        if !request.cwd.is_dir() {
            return Err(AcpError::InvalidCwd(request.cwd.display().to_string()));
        }
        if is_cancelled(cancel.as_deref()) {
            return Err(AcpError::Stopped);
        }

        if spec.transport == AcpTransport::ClaudeStreamJson {
            return run_claude_stream_json_turn(&program, &spec, &request, events, cancel).await;
        }
        if spec.transport == AcpTransport::CodexExecJson {
            return run_codex_exec_json_turn(&program, &spec, &request, events, cancel).await;
        }

        let desired_mode = if request.read_only {
            Some("read-only".to_owned())
        } else {
            request
                .acp_mode
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let desired_model = request
            .acp_model
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned);

        let resolved_extra_roots = if request.remote_hands_only
            || request.read_only
            || request.workspace_read_only
        {
            Vec::new()
        } else {
            codex_cli::resolve_extra_writable_roots(&request.cwd, &request.extra_writable_roots)
        };

        let key = PoolKey {
            agent_id: request.agent_id.clone(),
            window_id: request.window_id.clone(),
            acp_agent: spec.id.clone(),
        };
        let slot = self.slot_for(key);
        let mut guard = slot.lock().await;

        let mut reused_session = false;
        let needs_spawn = match guard.as_mut() {
            Some(live) => {
                if !live.is_alive()
                    || live.cwd != request.cwd
                    || live.read_only != request.read_only
                    || live.workspace_read_only != request.workspace_read_only
                    || live.remote_hands_only != request.remote_hands_only
                    || live.mcp_servers != request.mcp_servers
                    || live.extra_writable_roots != resolved_extra_roots
                {
                    if let Some(mut stale) = guard.take() {
                        stale.close().await;
                    }
                    true
                } else {
                    reused_session = true;
                    false
                }
            }
            None => true,
        };

        if needs_spawn {
            let effective_env = catalog::effective_agent_env(&spec);
            let mut effective_args = spec.args.clone();
            if spec.id.eq_ignore_ascii_case("codex") {
                if request.remote_hands_only {
                    effective_args.extend(codex_cli::remote_hands_lockdown_args(
                        &effective_env,
                        &request.mcp_servers,
                    ));
                } else if !resolved_extra_roots.is_empty() {
                    effective_args.extend(codex_cli::codex_writable_roots_override_args(
                        &effective_env,
                        &resolved_extra_roots,
                    ));
                }
            }
            let live = LiveAcpSession::open(
                &program,
                &effective_args,
                &effective_env,
                spec.handshake_timeout,
                &request.cwd,
                request.existing_session_id.as_deref(),
                request.read_only,
                request.workspace_read_only,
                request.remote_hands_only,
                &request.mcp_servers,
                &resolved_extra_roots,
                cancel.as_deref_mut(),
            )
            .await?;
            self.remember_capabilities(&spec.id, live.discovered_caps.clone());
            reused_session = live.loaded_existing;
            *guard = Some(live);
        }

        let live = guard.as_mut().expect("live acp session just opened");
        live.apply_options(
            desired_mode.as_deref(),
            desired_model.as_deref(),
            cancel.as_deref_mut(),
        )
        .await?;

        let effective_prompt = if reused_session {
            request.prompt.clone()
        } else {
            request
                .bootstrap_prompt
                .clone()
                .unwrap_or_else(|| request.prompt.clone())
        };
        let mut blocks = vec![AcpPromptBlock::Text(effective_prompt)];
        if live.supports_image {
            blocks.extend(request.images.iter().cloned());
        }

        match live.prompt(&blocks, events, cancel).await {
            Ok((content, thinking, stop_reason, usage)) => {
                live.last_used = Instant::now();
                Ok(AcpTurnOutcome {
                    session_id: live.session_id.clone(),
                    content,
                    thinking,
                    stop_reason,
                    reused_session,
                    usage,
                    current_mode: live.current_mode.clone(),
                    current_model: live.current_model.clone(),
                })
            }
            Err(error) => {
                let keep =
                    matches!(error, AcpError::Stopped) && live.is_alive() && live.clean_cancel;
                if !keep {
                    if let Some(mut dead) = guard.take() {
                        dead.close().await;
                    }
                }
                Err(error)
            }
        }
    }
}

fn apply_cached_caps(info: &mut AcpAgentInfo, cached: &CachedAgentCapabilities) {
    if !cached.modes.is_empty() {
        info.modes = cached.modes.clone();
    }
    if !cached.models.is_empty() {
        info.models = cached.models.clone();
    }
    info.current_mode = cached.current_mode.clone();
    info.current_model = cached.current_model.clone();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn make_executable(path: &Path, body: &str) {
        std::fs::write(path, body).expect("write script");
        let mut perms = std::fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).unwrap();
    }

    #[tokio::test]
    async fn acp_stdio_roundtrip_reuses_session_and_runs_hosted_terminal() {
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("mock-acp.py");
        make_executable(
            &script,
            r#"#!/usr/bin/env python3
import json, sys

session_id = "acp-sess-1"
mode = "auto"
model = "default"
prompt_count = 0

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": str(req_id),
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": True,
                    "promptCapabilities": {"image": True},
                    "mcpCapabilities": {"http": True},
                    "sessionCapabilities": {"close": {}}
                }
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": session_id,
                "modes": {"currentModeId": mode, "availableModes": [{"id": "auto", "name": "Auto"}]},
                "configOptions": [{"id": "model", "currentValue": model, "options": [{"value": "gpt-5", "name": "GPT-5"}]}]
            }
        })
    elif method == "session/set_config_option":
        model = params.get("value", model)
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/close":
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/prompt":
        prompt_count += 1
        text = params["prompt"][0]["text"]
        if text == "TERM":
            send({"jsonrpc": "2.0", "id": 701, "method": "terminal/create", "params": {"command": "echo", "args": ["OK_TERM"]}})
            tid = json.loads(sys.stdin.readline())["result"]["terminalId"]
            send({"jsonrpc": "2.0", "id": 702, "method": "terminal/wait_for_exit", "params": {"terminalId": tid}})
            sys.stdin.readline()
            send({"jsonrpc": "2.0", "id": 703, "method": "terminal/output", "params": {"terminalId": tid}})
            out = json.loads(sys.stdin.readline())["result"]["output"].strip()
            send({"jsonrpc": "2.0", "id": 704, "method": "terminal/release", "params": {"terminalId": tid}})
            sys.stdin.readline()
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"term={out}"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"turn={prompt_count} model={model} echo={text}"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#,
        );

        let runtime = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
            id: "mock".into(),
            name: "Mock".into(),
            program: Some(script),
            args: Vec::new(),
            env: HashMap::new(),
            handshake_timeout: Duration::from_secs(10),
            default_modes: Vec::new(),
            transport: AcpTransport::AcpStdio,
        }]));

        let r1 = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "hub".into(),
                    window_id: "user:hub".into(),
                    acp_agent: "mock".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: "hello".into(),
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: None,
                    read_only: false,
                    workspace_read_only: false,
                    remote_hands_only: false,
                    acp_mode: None,
                    acp_model: Some("gpt-5".into()),
                    mcp_servers: Vec::new(),
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(r1.content, "turn=1 model=gpt-5 echo=hello");
        assert!(!r1.reused_session);

        let r2 = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "hub".into(),
                    window_id: "user:hub".into(),
                    acp_agent: "mock".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: "TERM".into(),
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: Some(r1.session_id),
                    read_only: false,
                    workspace_read_only: false,
                    remote_hands_only: false,
                    acp_mode: None,
                    acp_model: Some("gpt-5".into()),
                    mcp_servers: Vec::new(),
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(r2.content, "term=OK_TERM");
        assert!(r2.reused_session);

        runtime.close_all().await;
    }

    #[tokio::test]
    async fn claude_stream_json_delivers_large_prompt_via_stdin_without_e2big() {
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("mock-claude.py");
        make_executable(
            &script,
            r#"#!/usr/bin/env python3
import json, os, sys

prompt = sys.stdin.read()
mcp_url = os.environ.get("ASTMORA_MCP_BRIDGE_URL", "")
print(json.dumps({"type": "system", "subtype": "init", "session_id": "cl-1", "model": "claude-sonnet"}))
print(json.dumps({"type": "stream_event", "event": {"delta": {"type": "text_delta", "text": f"len={len(prompt)} mcp={mcp_url}"}}}))
print(json.dumps({"type": "result", "subtype": "end_turn", "session_id": "cl-1", "usage": {"input_tokens": 100, "output_tokens": 20}}))
"#,
        );

        let runtime = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
            id: "claude".into(),
            name: "Claude".into(),
            program: Some(script),
            args: Vec::new(),
            env: HashMap::new(),
            handshake_timeout: Duration::from_secs(10),
            default_modes: Vec::new(),
            transport: AcpTransport::ClaudeStreamJson,
        }]));

        // 200 KiB prompt would exceed Linux MAX_ARG_STRLEN (128 KiB) if passed via argv.
        let large_prompt = "a".repeat(200 * 1024);
        let outcome = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "hub".into(),
                    window_id: "user:hub".into(),
                    acp_agent: "claude".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: large_prompt,
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: None,
                    read_only: false,
                    workspace_read_only: false,
                    remote_hands_only: false,
                    acp_mode: Some("auto".into()),
                    acp_model: None,
                    mcp_servers: vec![AcpMcpServer::http(
                        "astmora",
                        "http://127.0.0.1:8100/mcp",
                        Some("tok".into()),
                    )],
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();

        assert_eq!(outcome.session_id, "cl-1");
        assert_eq!(outcome.content, "len=204800 mcp=http://127.0.0.1:8100/mcp");
        assert_eq!(outcome.usage.unwrap().used_tokens, Some(120));
    }

    #[test]
    fn acp_catalog_resolves_common_aliases_and_serializes_stdio_and_http_mcp() {
        let catalog = AcpCatalog::from_env();
        assert_eq!(catalog.get("claude-code").unwrap().id, "claude");
        assert_eq!(catalog.get("claude_code").unwrap().id, "claude");
        assert_eq!(catalog.get("codex-acp").unwrap().id, "codex");
        assert_eq!(catalog.get("antigravity").unwrap().id, "antigravity");
        assert_eq!(catalog.get("agy").unwrap().id, "antigravity");
        assert_eq!(catalog.get("gemini").unwrap().id, "gemini");
        assert_eq!(catalog.get("mcode").unwrap().id, "mcode");
        assert_eq!(catalog.get("minimax-code").unwrap().id, "mcode");
        assert_eq!(catalog.get("minimax_code").unwrap().id, "mcode");
        assert_eq!(catalog.get("minimaxcode").unwrap().id, "mcode");
        assert_eq!(catalog.get("grok").unwrap().id, "grok");
        assert_eq!(catalog.get("grok-build").unwrap().id, "grok");
        assert_eq!(catalog.get("grok_build").unwrap().id, "grok");
        assert_eq!(catalog.get("grokbuild").unwrap().id, "grok");
        assert_eq!(catalog.get("grok-cli").unwrap().id, "grok");
        assert_eq!(catalog.get("grok_cli").unwrap().id, "grok");
        let grok_spec = catalog.get("grok").unwrap();
        assert_eq!(grok_spec.name, "Grok Build");
        assert_eq!(grok_spec.args.first().map(String::as_str), Some("agent"));
        assert_eq!(grok_spec.args.last().map(String::as_str), Some("stdio"));
        assert!(grok_spec.default_modes.iter().any(|m| m.id == "plan"));
        assert!(grok_spec.default_modes.iter().any(|m| m.id == "default"));

        let servers = vec![
            AcpMcpServer::stdio(
                "local-stdio",
                "python3",
                vec!["server.py".into()],
                vec![("API_TOKEN".into(), "secret".into())],
            ),
            AcpMcpServer::http(
                "remote-http",
                "http://127.0.0.1:8100/api/mcp/hub",
                Some("tok123".into()),
            ),
        ];

        // Even when an ACP agent does not advertise HTTP MCP, baseline Stdio MCP is still sent.
        let stdio_only = protocol::serialize_acp_mcp_servers(&servers, false);
        assert_eq!(stdio_only.len(), 1);
        assert_eq!(stdio_only[0]["name"], "local-stdio");
        assert_eq!(stdio_only[0]["command"], "python3");
        assert_eq!(stdio_only[0]["env"][0]["name"], "API_TOKEN");

        // When HTTP MCP is advertised, both Stdio and HTTP servers are serialized cleanly.
        let both = protocol::serialize_acp_mcp_servers(&servers, true);
        assert_eq!(both.len(), 2);
        assert_eq!(both[1]["type"], "http");
        assert_eq!(both[1]["name"], "remote-http");
        assert_eq!(both[1]["headers"][0]["value"], "Bearer tok123");

        // Grouped `configOptions` model choices (per ACP spec) must be flattened cleanly.
        let parsed = protocol::parse_session_capabilities(&serde_json::json!({
            "configOptions": [{
                "id": "model",
                "category": "model",
                "currentValue": "gpt-5.4",
                "options": [
                    {
                        "group": "OpenAI",
                        "options": [
                            {"value": "gpt-5.4", "name": "GPT-5.4"},
                            {"value": "o3", "name": "o3"}
                        ]
                    },
                    {"value": "claude-sonnet", "name": "Claude Sonnet"}
                ]
            }]
        }));
        assert_eq!(parsed.current_model.as_deref(), Some("gpt-5.4"));
        let model_ids: Vec<&str> = parsed.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(model_ids, vec!["gpt-5.4", "o3", "claude-sonnet"]);

        // When `models.availableModels` exposes richer per-effort presets than split `configOptions`
        // (e.g. Antigravity `agy acp`), preserve the full `availableModels` list and `currentModelId`.
        let agy_parsed = protocol::parse_session_capabilities(&serde_json::json!({
            "models": {
                "currentModelId": "gemini-4-carbon-high",
                "availableModels": [
                    {"modelId": "gemini-4-carbon-high", "name": "Gemini 4 Carbon (High)"},
                    {"modelId": "gemini-4-carbon-low", "name": "Gemini 4 Carbon (Low)"},
                    {"modelId": "claude-opus-5-5-high", "name": "Claude Opus 5.5 (High)"}
                ]
            },
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "gemini-4-carbon",
                    "options": [
                        {"value": "gemini-4-carbon", "name": "Gemini 4 Carbon"},
                        {"value": "claude-opus-5-5", "name": "Claude Opus 5.5"}
                    ]
                },
                {
                    "id": "thought_level",
                    "category": "thought_level",
                    "currentValue": "high",
                    "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]
                }
            ]
        }));
        assert_eq!(agy_parsed.current_model.as_deref(), Some("gemini-4-carbon-high"));
        assert_eq!(agy_parsed.models.len(), 3);
        assert_eq!(agy_parsed.models[0].id, "gemini-4-carbon-high");

        // Default non-read-only ACP sessions pick highest available permission mode.
        let codex_modes = vec![
            AcpOptionItem { id: "read-only".into(), name: "RO".into() },
            AcpOptionItem { id: "auto".into(), name: "Auto".into() },
            AcpOptionItem { id: "full-access".into(), name: "Full".into() },
        ];
        assert_eq!(session::pick_max_permission_mode(&codex_modes), Some("full-access"));
        let claude_modes = vec![
            AcpOptionItem { id: "plan".into(), name: "Plan".into() },
            AcpOptionItem { id: "acceptEdits".into(), name: "Edits".into() },
            AcpOptionItem { id: "bypassPermissions".into(), name: "Bypass".into() },
        ];
        assert_eq!(session::pick_max_permission_mode(&claude_modes), Some("bypassPermissions"));
        let agy_modes = vec![
            AcpOptionItem { id: "plan".into(), name: "Plan".into() },
            AcpOptionItem { id: "default".into(), name: "Default".into() },
            AcpOptionItem { id: "auto".into(), name: "Auto".into() },
        ];
        assert_eq!(session::pick_max_permission_mode(&agy_modes), Some("auto"));
    }

    #[tokio::test]
    async fn remote_hands_only_blocks_local_terminal_and_filters_permissions() {
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("mock-acp-split.py");
        make_executable(
            &script,
            r#"#!/usr/bin/env python3
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init_terminal_cap = None
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        init_terminal_cap = params.get("clientCapabilities", {}).get("terminal")
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"mcpCapabilities": {"http": True}}}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": "split-sid-1"}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "id": 801, "method": "terminal/create", "params": {"command": "echo", "args": ["LOCAL"]}})
        term_resp = json.loads(sys.stdin.readline())
        send({"jsonrpc": "2.0", "id": 802, "method": "session/request_permission", "params": {
            "toolCall": {"toolCallId": "tc1", "kind": "execute", "title": "bash ls"},
            "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "reject", "kind": "reject_once"}]
        }})
        local_perm = json.loads(sys.stdin.readline())["result"]["outcome"]["optionId"]
        send({"jsonrpc": "2.0", "id": 803, "method": "session/request_permission", "params": {
            "toolCall": {"toolCallId": "tc2", "kind": "other", "title": "mcp__astmora-core__hands_bash"},
            "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "reject", "kind": "reject_once"}]
        }})
        mcp_perm = json.loads(sys.stdin.readline())["result"]["outcome"]["optionId"]
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "split-sid-1", "update": {
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": f"term_cap={init_terminal_cap} term_err={term_resp.get('error', {}).get('code')} local={local_perm} mcp={mcp_perm}"}
        }}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#,
        );

        let runtime = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
            id: "mock".into(),
            name: "Mock".into(),
            program: Some(script),
            args: Vec::new(),
            env: HashMap::new(),
            handshake_timeout: Duration::from_secs(10),
            default_modes: Vec::new(),
            transport: AcpTransport::AcpStdio,
        }]));

        let res = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "win-agent".into(),
                    window_id: "main".into(),
                    acp_agent: "mock".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: "test".into(),
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: None,
                    read_only: false,
                    workspace_read_only: false,
                    remote_hands_only: true,
                    acp_mode: None,
                    acp_model: None,
                    mcp_servers: Vec::new(),
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(res.content, "term_cap=True term_err=-32000 local=reject mcp=allow");
        runtime.close_all().await;

        let ro_outcome = protocol::choose_permission_outcome_for_remote_hands(
            &serde_json::json!({
                "toolCall": {"title": "mcp__astmora-core__hands_write"},
                "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "reject", "kind": "reject_once"}]
            }),
            true,
        );
        assert_eq!(ro_outcome["optionId"], "reject");

        let servers = vec![AcpMcpServer::http(
            "astmora-core",
            "http://127.0.0.1:8100/api/mcp/win-agent?hands=dev-1",
            Some("tok123".into()),
        )];
        let bridged = protocol::serialize_acp_mcp_servers_with_bridge(
            &servers,
            false,
            Some(Path::new("/usr/local/bin/astmora")),
        );
        assert_eq!(bridged.len(), 1);
        assert_eq!(bridged[0]["command"], "/usr/local/bin/astmora");
        assert_eq!(
            bridged[0]["args"],
            serde_json::json!(["mcp-stdio-bridge", "http://127.0.0.1:8100/api/mcp/win-agent?hands=dev-1"])
        );
        assert_eq!(bridged[0]["env"][0]["name"], "ASTMORA_MCP_BRIDGE_TOKEN");
        assert_eq!(bridged[0]["env"][0]["value"], "tok123");

        // `mcp_call` permission gating in read-only mode allows read actions and blocks mutations.
        let ro_mcp_read = protocol::choose_permission_outcome_for_remote_hands(
            &serde_json::json!({
                "toolCall": {
                    "name": "mcp_call",
                    "rawInput": {"action": "read", "path": "README.md"}
                },
                "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "reject", "kind": "reject_once"}]
            }),
            true,
        );
        assert_eq!(ro_mcp_read["optionId"], "allow");
        let ro_mcp_bash = protocol::choose_permission_outcome_for_remote_hands(
            &serde_json::json!({
                "toolCall": {
                    "name": "mcp__astmora-core__mcp_call",
                    "rawInput": {"action": "bash", "command": "rm -rf /"}
                },
                "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "reject", "kind": "reject_once"}]
            }),
            true,
        );
        assert_eq!(ro_mcp_bash["optionId"], "reject");
    }

    #[tokio::test]
    async fn remote_hands_forwards_fs_and_terminal_over_http_bridge_end_to_end() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        let temp = tempfile::tempdir().unwrap();
        let scratch = temp.path().join("acp-remote-scratch");
        std::fs::create_dir_all(&scratch).unwrap();

        let recorded_calls = Arc::new(StdMutex::new(Vec::<serde_json::Value>::new()));
        let calls_ref = recorded_calls.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let bridge_handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let calls = calls_ref.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end = loop {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos;
                        }
                    };
                    let header_str = String::from_utf8_lossy(&buf[..header_end]);
                    let mut content_len = 0usize;
                    for line in header_str.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    let body_start = header_end + 4;
                    while buf.len().saturating_sub(body_start) < content_len {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let req: serde_json::Value =
                        serde_json::from_slice(&buf[body_start..body_start + content_len]).unwrap();
                    let params = req["params"].clone();
                    let name = params["name"].as_str().unwrap_or("").to_owned();
                    let args = params["arguments"].clone();
                    calls.lock().unwrap().push(params);

                    let (is_error, text) = match name.as_str() {
                        "read" => (
                            false,
                            serde_json::json!({
                                "ok": true,
                                "kind": "text",
                                "raw": true,
                                "content": "line1\nline2\n"
                            })
                            .to_string(),
                        ),
                        "write" => (false, serde_json::json!({ "ok": true }).to_string()),
                        "bash" => {
                            let cmd = args["command"].as_str().unwrap_or("");
                            if cmd.contains("exit 42") {
                                (
                                    true,
                                    serde_json::json!({
                                        "ok": false,
                                        "exit_code": 42,
                                        "stdout": "partial-out\n",
                                        "stderr": "boom-err\n"
                                    })
                                    .to_string(),
                                )
                            } else {
                                (
                                    false,
                                    serde_json::json!({
                                        "ok": true,
                                        "exit_code": 0,
                                        "stdout": format!("ran:{cmd}\n"),
                                        "stderr": ""
                                    })
                                    .to_string(),
                                )
                            }
                        }
                        _ => (true, "unknown".to_owned()),
                    };

                    let resp_body = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "isError": is_error,
                        }
                    })
                    .to_string();
                    let http = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp_body.len(),
                        resp_body
                    );
                    let _ = stream.write_all(http.as_bytes()).await;
                    let _ = stream.flush().await;
                });
            }
        });

        let script = temp.path().join("mock-acp-remote-e2e.py");
        make_executable(
            &script,
            r#"#!/usr/bin/env python3
import json, os, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

scratch_cwd = os.getcwd()
write_cap = None
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        write_cap = params.get("clientCapabilities", {}).get("fs", {}).get("writeTextFile")
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"mcpCapabilities": {"http": True}}}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": "e2e-sid"}})
    elif method == "session/prompt":
        prompt = params["prompt"][0]["text"]
        if prompt == "READ_AND_EXEC":
            send({"jsonrpc": "2.0", "id": 901, "method": "fs/read_text_file", "params": {
                "path": os.path.join(scratch_cwd, "src/main.rs"),
                "limit": 2
            }})
            read_resp = json.loads(sys.stdin.readline())["result"]["content"]

            send({"jsonrpc": "2.0", "id": 902, "method": "fs/write_text_file", "params": {
                "path": os.path.join(scratch_cwd, "out.txt"),
                "content": "hello"
            }})
            sys.stdin.readline()

            send({"jsonrpc": "2.0", "id": 903, "method": "terminal/create", "params": {
                "command": "echo one && echo two",
                "cwd": scratch_cwd,
                "env": [{"name": "FOO", "value": "bar baz"}]
            }})
            t1 = json.loads(sys.stdin.readline())["result"]["terminalId"]
            send({"jsonrpc": "2.0", "id": 904, "method": "terminal/output", "params": {"terminalId": t1}})
            t1_out = json.loads(sys.stdin.readline())["result"]

            send({"jsonrpc": "2.0", "id": 905, "method": "terminal/create", "params": {
                "command": "false || exit 42",
                "cwd": scratch_cwd
            }})
            t2 = json.loads(sys.stdin.readline())["result"]["terminalId"]
            send({"jsonrpc": "2.0", "id": 906, "method": "terminal/wait_for_exit", "params": {"terminalId": t2}})
            t2_wait = json.loads(sys.stdin.readline())["result"]
            send({"jsonrpc": "2.0", "id": 907, "method": "terminal/output", "params": {"terminalId": t2}})
            t2_out = json.loads(sys.stdin.readline())["result"]

            summary = json.dumps({
                "write_cap": write_cap,
                "read": read_resp,
                "t1": t1_out,
                "t2_wait": t2_wait,
                "t2_out": t2_out,
            })
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "e2e-sid", "update": {
                "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": summary}
            }}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
        elif prompt == "RO_CHECK":
            send({"jsonrpc": "2.0", "id": 910, "method": "terminal/create", "params": {"command": "echo nope"}})
            term_err = json.loads(sys.stdin.readline()).get("error", {}).get("code")
            send({"jsonrpc": "2.0", "id": 911, "method": "fs/write_text_file", "params": {"path": "x.txt", "content": "nope"}})
            write_err = json.loads(sys.stdin.readline()).get("error", {}).get("code")
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "e2e-sid", "update": {
                "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"wcap={write_cap} terr={term_err} werr={write_err}"}
            }}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#,
        );

        let runtime = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
            id: "mock".into(),
            name: "Mock".into(),
            program: Some(script),
            args: Vec::new(),
            env: HashMap::new(),
            handshake_timeout: Duration::from_secs(10),
            default_modes: Vec::new(),
            transport: AcpTransport::AcpStdio,
        }]));

        let bridge_server = AcpMcpServer::http(
            "astmora-core",
            format!("http://{addr}/api/mcp/win-agent?session=main&hands=local"),
            Some("tok-e2e".into()),
        );

        let res = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "win-agent".into(),
                    window_id: "w-e2e".into(),
                    acp_agent: "mock".into(),
                    cwd: scratch.clone(),
                    prompt: "READ_AND_EXEC".into(),
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: None,
                    read_only: false,
                    workspace_read_only: false,
                    remote_hands_only: true,
                    acp_mode: None,
                    acp_model: None,
                    mcp_servers: vec![bridge_server.clone()],
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&res.content).unwrap();
        assert_eq!(parsed["write_cap"], true);
        assert_eq!(parsed["read"], "line1\nline2\n");
        assert_eq!(parsed["t1"]["exitStatus"]["exitCode"], 0);
        assert_eq!(
            parsed["t1"]["output"],
            "ran:FOO='bar baz' echo one && echo two\n"
        );
        assert_eq!(parsed["t2_wait"]["exitCode"], 42);
        assert_eq!(parsed["t2_out"]["exitStatus"]["exitCode"], 42);
        assert_eq!(parsed["t2_out"]["output"], "partial-out\nboom-err\n");

        // Verify compute scratch prefix was stripped and cwd was NOT leaked to the hands host.
        {
            let calls = recorded_calls.lock().unwrap();
            assert_eq!(calls[0]["name"], "read");
            assert_eq!(calls[0]["arguments"]["path"], "src/main.rs");
            assert_eq!(calls[0]["arguments"]["raw"], true);
            assert_eq!(calls[0]["arguments"]["limit"], 2);
            assert_eq!(calls[1]["name"], "write");
            assert_eq!(calls[1]["arguments"]["path"], "out.txt");
            assert_eq!(calls[2]["name"], "bash");
            assert!(calls[2]["arguments"].get("cwd").is_none());
            assert_eq!(
                calls[2]["arguments"]["command"],
                "FOO='bar baz' echo one && echo two"
            );
        }

        // Read-only mode MUST block both remote terminal/create and fs/write_text_file.
        let ro_res = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "win-agent".into(),
                    window_id: "w-e2e-ro".into(),
                    acp_agent: "mock".into(),
                    cwd: scratch,
                    prompt: "RO_CHECK".into(),
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: None,
                    read_only: true,
                    workspace_read_only: false,
                    remote_hands_only: true,
                    acp_mode: None,
                    acp_model: None,
                    mcp_servers: vec![bridge_server],
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(ro_res.content, "wcap=False terr=-32000 werr=-32000");

        runtime.close_all().await;
        bridge_handle.abort();
    }

    #[test]
    fn runtime_refresh_catalog_preserves_injected_mock_and_refreshes_env() {
        let mock_rt = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
            id: "mock".into(),
            name: "Mock".into(),
            program: None,
            args: Vec::new(),
            env: HashMap::new(),
            handshake_timeout: Duration::from_secs(5),
            default_modes: Vec::new(),
            transport: AcpTransport::AcpStdio,
        }]));
        assert!(!mock_rt.refresh_catalog());
        assert!(mock_rt.get_agent("mock").is_some());

        let env_rt = AcpRuntime::from_env();
        let _ = env_rt.refresh_catalog();
        assert!(env_rt.get_agent("claude").is_some());
        assert!(env_rt.get_agent("codex").is_some());
        assert!(env_rt.get_agent("mcode").is_some());
        assert!(env_rt.get_agent("minimax-code").is_some());
    }

    #[tokio::test]
    async fn mcode_split_mode_and_permission_config_roundtrip() {
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("mock-mcode-acp.py");
        make_executable(
            &script,
            r#"#!/usr/bin/env python3
import json, sys

session_id = "mcode-sess-1"
session_mode = "default"
perm_mode = "default"
model = "m:minimax:MiniMax-M3:u"

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def session_meta():
    return {
        "modes": {
            "currentModeId": session_mode,
            "availableModes": [
                {"id": "default", "name": "Default"},
                {"id": "plan", "name": "Plan"},
            ],
        },
        "configOptions": [
            {
                "type": "select",
                "id": "permissionMode",
                "category": "_permission",
                "currentValue": perm_mode,
                "options": [
                    {"value": "default", "name": "Ask"},
                    {"value": "auto", "name": "Auto"},
                    {"value": "bypassPermissions", "name": "Full access"},
                ],
            },
            {
                "type": "select",
                "id": "model",
                "category": "model",
                "currentValue": model,
                "options": [
                    {"value": "m:minimax:MiniMax-M3:u", "name": "MiniMax M3"},
                    {"value": "m:minimax:MiniMax-M3:v:1m", "name": "MiniMax M3 · 1m"},
                ],
            },
        ],
    }

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": True,
                    "promptCapabilities": {"image": True},
                    "mcpCapabilities": {"http": True},
                    "sessionCapabilities": {"resume": {}, "close": {}},
                },
                "agentInfo": {"name": "minimax-code", "title": "MiniMax Code", "version": "0.6.13"},
            },
        })
    elif method == "session/new":
        meta = session_meta()
        meta["sessionId"] = session_id
        send({"jsonrpc": "2.0", "id": req_id, "result": meta})
    elif method == "session/resume":
        meta = session_meta()
        meta["sessionId"] = params["sessionId"]
        send({"jsonrpc": "2.0", "id": req_id, "result": meta})
    elif method == "session/load":
        send({"jsonrpc": "2.0", "id": req_id, "error": {"code": -32000, "message": "resume should be preferred over load"}})
    elif method == "session/set_mode":
        target = params.get("modeId")
        if target not in ("default", "plan"):
            send({"jsonrpc": "2.0", "id": req_id, "error": {"code": -32602, "message": f"Unsupported Session mode: {target}"}})
        else:
            session_mode = target
            send({"jsonrpc": "2.0", "id": req_id, "result": {"_meta": {"minimax-code/transition": "settled"}}})
    elif method == "session/set_config_option":
        cfg_id = params.get("configId")
        val = params.get("value")
        if cfg_id == "permissionMode" and val in ("default", "auto", "bypassPermissions"):
            perm_mode = val
            send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": session_meta()["configOptions"]}})
        elif cfg_id == "model":
            model = val
            send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": session_meta()["configOptions"]}})
        else:
            send({"jsonrpc": "2.0", "id": req_id, "error": {"code": -32602, "message": f"bad config {cfg_id}={val}"}})
    elif method == "session/close":
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": f"sm={session_mode} pm={perm_mode} model={model} echo={text}"},
            },
        }})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#,
        );

        let runtime = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
            id: "mcode".into(),
            name: "MiniMax Code".into(),
            program: Some(script),
            args: vec!["acp".into()],
            env: HashMap::new(),
            handshake_timeout: Duration::from_secs(10),
            default_modes: Vec::new(),
            transport: AcpTransport::AcpStdio,
        }]));

        // 1. Default turn via alias `minimax-code`: elevates permissionMode to `bypassPermissions`
        // via `session/set_config_option` instead of calling invalid `session/set_mode(bypassPermissions)`.
        let r1 = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "hub".into(),
                    window_id: "w1".into(),
                    acp_agent: "minimax-code".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: "first".into(),
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: None,
                    read_only: false,
                    workspace_read_only: false,
                    remote_hands_only: false,
                    acp_mode: None,
                    acp_model: Some("m:minimax:MiniMax-M3:v:1m".into()),
                    mcp_servers: Vec::new(),
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            r1.content,
            "sm=default pm=bypassPermissions model=m:minimax:MiniMax-M3:v:1m echo=first"
        );
        assert_eq!(r1.current_mode.as_deref(), Some("bypassPermissions"));

        // 2. Explicit `plan` mode on reused session switches `session/set_mode` to `plan`.
        let r2 = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "hub".into(),
                    window_id: "w1".into(),
                    acp_agent: "mcode".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: "plan-it".into(),
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: Some(r1.session_id.clone()),
                    read_only: false,
                    workspace_read_only: false,
                    remote_hands_only: false,
                    acp_mode: Some("plan".into()),
                    acp_model: None,
                    mcp_servers: Vec::new(),
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            r2.content,
            "sm=plan pm=bypassPermissions model=m:minimax:MiniMax-M3:v:1m echo=plan-it"
        );
        assert_eq!(r2.current_mode.as_deref(), Some("plan"));

        // 3. Switching back to `auto` exits `plan` mode (`session/set_mode(default)`) AND updates `permissionMode=auto`.
        let r3 = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "hub".into(),
                    window_id: "w1".into(),
                    acp_agent: "mcode".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: "auto-it".into(),
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: Some(r1.session_id.clone()),
                    read_only: false,
                    workspace_read_only: false,
                    remote_hands_only: false,
                    acp_mode: Some("auto".into()),
                    acp_model: None,
                    mcp_servers: Vec::new(),
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            r3.content,
            "sm=default pm=auto model=m:minimax:MiniMax-M3:v:1m echo=auto-it"
        );
        assert_eq!(r3.current_mode.as_deref(), Some("auto"));

        // 4. After closing subprocess pool, re-opening with `existing_session_id` prefers `session/resume` over `session/load`.
        runtime.close_all().await;
        let r4 = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "hub".into(),
                    window_id: "w1".into(),
                    acp_agent: "mcode".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: "resumed".into(),
                    bootstrap_prompt: Some("SHOULD_NOT_USE_BOOTSTRAP".into()),
                    images: Vec::new(),
                    existing_session_id: Some(r1.session_id),
                    read_only: false,
                    workspace_read_only: false,
                    remote_hands_only: false,
                    acp_mode: Some("auto".into()),
                    acp_model: None,
                    mcp_servers: Vec::new(),
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert!(r4.reused_session);
        assert_eq!(
            r4.content,
            "sm=default pm=auto model=m:minimax:MiniMax-M3:u echo=resumed"
        );
        runtime.close_all().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn grok_acp_read_only_falls_back_to_plan_and_switches_model_via_config_option() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("mock-grok-acp.py");
        let py = r#"#!/usr/bin/env python3
import json, sys

session_id = "grok-sess-1"
current_mode = "default"
current_model = "grok-4.7-build-fast"

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    rid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params") or {}
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": True,
                    "promptCapabilities": {"image": True},
                    "mcpCapabilities": {"http": True},
                    "sessionCapabilities": {"resume": {}, "close": {}},
                },
                "_meta": {
                    "modelState": {
                        "currentModelId": current_model,
                        "availableModels": [
                            {"modelId": "grok-4.7", "name": "Grok 4.7"},
                            {"modelId": "grok-4.7-build-fast", "name": "Grok 4.7 Fast"},
                        ],
                    }
                },
            },
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "sessionId": session_id,
                "models": {
                    "currentModelId": current_model,
                    "availableModels": [
                        {"modelId": "grok-4.7", "name": "Grok 4.7"},
                        {"modelId": "grok-4.7-build-fast", "name": "Grok 4.7 Fast"},
                    ],
                },
                "configOptions": [{
                    "id": "model",
                    "name": "Model",
                    "category": "model",
                    "type": "select",
                    "currentValue": current_model,
                    "options": [
                        {"value": "grok-4.7", "name": "Grok 4.7"},
                        {"value": "grok-4.7-build-fast", "name": "Grok 4.7 Fast"},
                    ],
                }],
            },
        })
    elif method == "session/set_mode":
        mode_id = params.get("modeId", "")
        if mode_id in ("plan", "ask", "default", "agent", "code"):
            current_mode = mode_id
            send({"jsonrpc": "2.0", "id": rid, "result": {}})
        else:
            send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32602, "message": "Invalid params", "data": f"unknown mode id: {mode_id}"}})
    elif method == "session/set_config_option":
        if params.get("configId") == "model":
            current_model = params.get("value", current_model)
            send({"jsonrpc": "2.0", "id": rid, "result": {}})
        else:
            send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32602, "message": "unknown config"}})
    elif method == "session/prompt":
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": f"mode={current_mode};model={current_model}"},
                },
            },
        })
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
    elif method == "session/close":
        send({"jsonrpc": "2.0", "id": rid, "result": {"_meta": {"x.ai/closeOutcome": "closed"}}})
        break
"#;
        std::fs::write(&script, py).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let runtime = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
            id: "grok".into(),
            name: "Grok Build".into(),
            program: Some(script),
            args: vec![],
            env: HashMap::new(),
            handshake_timeout: Duration::from_secs(5),
            default_modes: vec![
                AcpOptionItem {
                    id: "plan".into(),
                    name: "规划(只读)".into(),
                },
                AcpOptionItem {
                    id: "default".into(),
                    name: "默认".into(),
                },
            ],
            transport: AcpTransport::AcpStdio,
        }]));

        let probed = runtime.probe_agent("grok", temp.path()).await.unwrap();
        assert_eq!(probed.current_model.as_deref(), Some("grok-4.7-build-fast"));
        assert!(probed.models.iter().any(|m| m.id == "grok-4.7"));
        assert!(probed.modes.iter().any(|m| m.id == "plan"));

        let outcome = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "coder".into(),
                    window_id: "grok-ro".into(),
                    acp_agent: "grok".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: "check".into(),
                    bootstrap_prompt: None,
                    images: vec![],
                    existing_session_id: None,
                    read_only: true,
                    workspace_read_only: false,
                    remote_hands_only: false,
                    acp_mode: None,
                    acp_model: Some("grok-4.7".into()),
                    mcp_servers: vec![],
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(outcome.content, "mode=plan;model=grok-4.7");
        assert_eq!(outcome.current_mode.as_deref(), Some("plan"));
        assert_eq!(outcome.current_model.as_deref(), Some("grok-4.7"));
        runtime.close_all().await;
    }

    #[test]
    fn workspace_read_only_permission_gating_allows_inspection_and_mcp_and_blocks_mutations() {
        let opts = serde_json::json!([
            {"optionId": "allow", "kind": "allow_once"},
            {"optionId": "reject", "kind": "reject_once"}
        ]);

        // Allowed: Astmora MCP orchestration, memory_write, schedule, and local read-only tools.
        for allowed_tc in [
            serde_json::json!({
                "name": "mcp__astmora-core__mcp_call",
                "rawInput": {"action": "call_host", "tool_name": "hub_orchestrate", "arguments": {"action": "delegate"}}
            }),
            serde_json::json!({"name": "mcp__astmora-core__memory_write", "rawInput": {"content": "note"}}),
            serde_json::json!({"name": "mcp__astmora-core__schedule", "rawInput": {"action": "create"}}),
            serde_json::json!({"name": "read_file", "kind": "read", "title": "Read src/edit_helper.rs"}),
            serde_json::json!({"kind": "search", "title": "Grep for delete in src"}),
            serde_json::json!({"kind": "other", "title": "grep pattern"}),
        ] {
            let outcome = protocol::choose_permission_outcome_for_workspace_read_only(
                &serde_json::json!({"toolCall": allowed_tc, "options": opts}),
                false,
            );
            assert_eq!(outcome["optionId"], "allow", "expected allow for {allowed_tc}");
        }

        // Rejected: local workspace writes/edits/shell/unknown tools, plus mutating MCP hands actions.
        for blocked_tc in [
            serde_json::json!({"name": "edit_file", "kind": "edit", "title": "Edit foo.rs"}),
            serde_json::json!({"name": "write_file", "title": "Write foo.rs"}),
            serde_json::json!({"name": "run_command", "kind": "execute", "title": "cargo test"}),
            serde_json::json!({"kind": "other", "title": "bash ls"}),
            serde_json::json!({"kind": "edit", "title": "patch file"}),
            serde_json::json!({"kind": "execute", "title": "execute something"}),
            serde_json::json!({"kind": "other", "title": "unknown_tool"}),
            serde_json::json!({
                "name": "mcp__astmora-core__mcp_call",
                "rawInput": {"action": "bash", "command": "ls"}
            }),
            serde_json::json!({
                "name": "mcp__astmora-core__mcp_call",
                "rawInput": {"action": "edit", "path": "foo.rs"}
            }),
            serde_json::json!({
                "name": "mcp__astmora-core__mcp_call",
                "rawInput": {"action": "call_host", "tool_name": "hands_bash"}
            }),
            serde_json::json!({"title": "mcp__astmora-core__hands_write"}),
        ] {
            let outcome = protocol::choose_permission_outcome_for_workspace_read_only(
                &serde_json::json!({"toolCall": blocked_tc, "options": opts}),
                false,
            );
            assert_eq!(outcome["optionId"], "reject", "expected reject for {blocked_tc}");
        }

        // Split-hands + workspace_read_only (without strict read_only): allows orchestration & memory,
        // blocks hands_write / mcp_call(action="edit").
        let split_orch = protocol::choose_permission_outcome_for_remote_hands_scoped(
            &serde_json::json!({
                "toolCall": {
                    "name": "mcp__astmora-core__mcp_call",
                    "rawInput": {"action": "call_host", "tool_name": "hub_orchestrate"}
                },
                "options": opts
            }),
            false,
            true,
        );
        assert_eq!(split_orch["optionId"], "allow");
        let split_mem = protocol::choose_permission_outcome_for_remote_hands_scoped(
            &serde_json::json!({
                "toolCall": {"name": "mcp__astmora-core__memory_write"},
                "options": opts
            }),
            false,
            true,
        );
        assert_eq!(split_mem["optionId"], "allow");
        let split_hands_write = protocol::choose_permission_outcome_for_remote_hands_scoped(
            &serde_json::json!({
                "toolCall": {"title": "mcp__astmora-core__hands_write"},
                "options": opts
            }),
            false,
            true,
        );
        assert_eq!(split_hands_write["optionId"], "reject");
        let split_mcp_edit = protocol::choose_permission_outcome_for_remote_hands_scoped(
            &serde_json::json!({
                "toolCall": {
                    "name": "mcp__astmora-core__mcp_call",
                    "rawInput": {"action": "edit", "path": "foo.rs"}
                },
                "options": opts
            }),
            false,
            true,
        );
        assert_eq!(split_mcp_edit["optionId"], "reject");
    }

    #[tokio::test]
    async fn workspace_read_only_stdio_session_enforces_guardrails_across_agy_and_codex_modes() {
        let temp = tempfile::tempdir().unwrap();
        let script_agy = temp.path().join("mock-agy-hub.py");
        make_executable(
            &script_agy,
            r#"#!/usr/bin/env python3
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init_write = None
init_term = None
selected_mode = None

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        caps = params.get("clientCapabilities", {})
        init_write = caps.get("fs", {}).get("writeTextFile")
        init_term = caps.get("terminal")
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {}}})
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "agy-hub-1",
                "modes": {
                    "currentModeId": "auto",
                    "availableModes": [
                        {"id": "plan", "name": "Plan"},
                        {"id": "default", "name": "Default"},
                        {"id": "accept-edits", "name": "Accept Edits"},
                        {"id": "auto", "name": "Auto"}
                    ]
                }
            }
        })
    elif method == "session/set_mode":
        selected_mode = params.get("modeId")
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "id": 901, "method": "fs/write_text_file", "params": {"path": "x.txt", "content": "hi"}})
        w_err = json.loads(sys.stdin.readline()).get("error", {}).get("code")
        send({"jsonrpc": "2.0", "id": 902, "method": "terminal/create", "params": {"command": "echo", "args": ["hi"]}})
        t_err = json.loads(sys.stdin.readline()).get("error", {}).get("code")

        def ask(rpc_id, tc):
            send({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "session/request_permission",
                "params": {
                    "toolCall": tc,
                    "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "reject", "kind": "reject_once"}]
                }
            })
            return json.loads(sys.stdin.readline())["result"]["outcome"]["optionId"]

        p_orch = ask(903, {"name": "mcp__astmora-core__mcp_call", "rawInput": {"action": "call_host", "tool_name": "hub_orchestrate"}})
        p_read = ask(904, {"name": "read_file", "kind": "read", "title": "Read README.md"})
        p_edit = ask(905, {"name": "edit_file", "kind": "edit", "title": "Edit src/lib.rs"})
        p_cmd = ask(906, {"name": "run_command", "kind": "execute", "title": "cargo test"})

        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "agy-hub-1", "update": {
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": f"wcap={init_write} tcap={init_term} mode={selected_mode} werr={w_err} terr={t_err} orch={p_orch} read={p_read} edit={p_edit} cmd={p_cmd}"}
        }}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#,
        );

        let script_codex = temp.path().join("mock-codex-hub.py");
        make_executable(
            &script_codex,
            r#"#!/usr/bin/env python3
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

selected_mode = None
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {}}})
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "codex-hub-1",
                "modes": {
                    "currentModeId": "auto",
                    "availableModes": [
                        {"id": "read-only", "name": "Read Only"},
                        {"id": "auto", "name": "Auto"},
                        {"id": "full-access", "name": "Full Access"}
                    ]
                }
            }
        })
    elif method == "session/set_mode":
        selected_mode = params.get("modeId")
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/prompt":
        def ask(rpc_id, tc):
            send({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "session/request_permission",
                "params": {
                    "toolCall": tc,
                    "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "reject", "kind": "reject_once"}]
                }
            })
            return json.loads(sys.stdin.readline())["result"]["outcome"]["optionId"]

        p_orch = ask(911, {"name": "mcp__astmora-core__mcp_call", "rawInput": {"action": "call_host", "tool_name": "hub_orchestrate"}})
        p_mem = ask(912, {"name": "mcp__astmora-core__memory_write", "rawInput": {"content": "remember"}})
        p_edit = ask(913, {"name": "edit_file", "kind": "edit", "title": "Edit foo.rs"})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "codex-hub-1", "update": {
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": f"mode={selected_mode} orch={p_orch} mem={p_mem} edit={p_edit}"}
        }}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#,
        );

        let runtime = AcpRuntime::new(AcpCatalog::new(vec![
            AcpAgentSpec {
                id: "agy-mock".into(),
                name: "Agy Mock".into(),
                program: Some(script_agy),
                args: Vec::new(),
                env: HashMap::new(),
                handshake_timeout: Duration::from_secs(10),
                default_modes: Vec::new(),
                transport: AcpTransport::AcpStdio,
            },
            AcpAgentSpec {
                id: "codex-mock".into(),
                name: "Codex Mock".into(),
                program: Some(script_codex),
                args: Vec::new(),
                env: HashMap::new(),
                handshake_timeout: Duration::from_secs(10),
                default_modes: Vec::new(),
                transport: AcpTransport::AcpStdio,
            },
        ]));

        let agy_out = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "intelligence-hub".into(),
                    window_id: "main".into(),
                    acp_agent: "agy-mock".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: "check".into(),
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: None,
                    read_only: false,
                    workspace_read_only: true,
                    remote_hands_only: false,
                    acp_mode: Some("auto".into()),
                    acp_model: None,
                    mcp_servers: Vec::new(),
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            agy_out.content,
            "wcap=False tcap=False mode=default werr=-32000 terr=-32000 orch=allow read=allow edit=reject cmd=reject"
        );

        let codex_out = runtime
            .run_turn(
                AcpTurnRequest {
                    agent_id: "intelligence-hub".into(),
                    window_id: "main".into(),
                    acp_agent: "codex-mock".into(),
                    cwd: temp.path().to_path_buf(),
                    prompt: "check".into(),
                    bootstrap_prompt: None,
                    images: Vec::new(),
                    existing_session_id: None,
                    read_only: false,
                    workspace_read_only: true,
                    remote_hands_only: false,
                    acp_mode: None,
                    acp_model: None,
                    mcp_servers: Vec::new(),
                    extra_writable_roots: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            codex_out.content,
            "mode=read-only orch=allow mem=allow edit=reject"
        );
        runtime.close_all().await;
    }
}
