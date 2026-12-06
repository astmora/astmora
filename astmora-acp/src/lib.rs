mod cancel;
pub mod catalog;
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
        if !caps.models.is_empty() {
            entry.models = caps.models;
        }
        if caps.current_mode.is_some() {
            entry.current_mode = caps.current_mode;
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
                let timeout = spec.handshake_timeout.min(PROBE_TIMEOUT);
                match LiveAcpSession::open(
                    program,
                    &spec.args,
                    &spec.env,
                    timeout,
                    &effective_cwd,
                    None,
                    false,
                    false,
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
                    || live.remote_hands_only != request.remote_hands_only
                    || live.mcp_servers != request.mcp_servers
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
            let live = LiveAcpSession::open(
                &program,
                &spec.args,
                &spec.env,
                spec.handshake_timeout,
                &request.cwd,
                request.existing_session_id.as_deref(),
                request.read_only,
                request.remote_hands_only,
                &request.mcp_servers,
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
                    remote_hands_only: false,
                    acp_mode: None,
                    acp_model: Some("gpt-5".into()),
                    mcp_servers: Vec::new(),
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
                    remote_hands_only: false,
                    acp_mode: None,
                    acp_model: Some("gpt-5".into()),
                    mcp_servers: Vec::new(),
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
                    remote_hands_only: false,
                    acp_mode: Some("auto".into()),
                    acp_model: None,
                    mcp_servers: vec![AcpMcpServer::http(
                        "astmora",
                        "http://127.0.0.1:8100/mcp",
                        Some("tok".into()),
                    )],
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
        assert_eq!(catalog.get("gemini").unwrap().id, "gemini");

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
                    remote_hands_only: true,
                    acp_mode: None,
                    acp_model: None,
                    mcp_servers: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(res.content, "term_cap=False term_err=-32000 local=reject mcp=allow");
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
    }
}
