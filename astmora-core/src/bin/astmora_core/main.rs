mod attach;
mod bridge;
#[cfg(feature = "tui")]
mod tui;

use std::{
    io::{self, BufRead, IsTerminal, Write},
    path::PathBuf,
};

use serde_json::{json, Value};
use tokio::sync::mpsc;

use astmora_core::{
    capability::CapabilityRegistry,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, CollabStore, CredentialFilter,
        CredentialKind, CredentialScope, CredentialStore, DataPaths, HubTaskStore, ScheduleStore,
        SessionStore, UpsertCredentialRequest, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
    runtime::{
        run_turn_with_tournament, ApprovalDecision, CompactPolicy, PermissionMode, Runtime,
        RuntimeEvent, SchedulerConfig, SecurityPolicy, TournamentMode, TurnRequest,
    },
};

fn usage() {
    eprintln!(
        "astmora-core — Pure AI agent kernel with built-in CLI, TUI & headless RPC\n\n\
         USAGE:\n\
           astmora-core [tui] [--agent <id>] [--model <m>] [--permission-mode <mode>] [--yolo]\n\
                                                                  Launch interactive TUI (default on TTY)\n\
           astmora-core run [--agent <id>] [--session <sid>] [--model <m>] [--plugins <csv>] [--tournament adaptive|always] [--permission-mode <mode>] [--yolo] [--wait|-w] [--wait-timeout <sec>] <message>\n\
                                                                  Run a streaming turn (optionally wait for background delegations/forks)\n\
           astmora-core attach [--url <origin>] [--agent <id>] [--session <sid>] [--token <tok>] [--once <prompt>]\n\
                                                                  Attach interactively to a running astmora daemon over HTTP+SSE\n\
           astmora-core resume [--url <origin>] [--agent <id>] [--session <sid>] [--token <tok>] [--once <prompt>]\n\
                                                                  Resume session history and attach to a running astmora daemon\n\
           astmora-core status                                    Print runtime status JSON\n\
           astmora-core agents                                    List configured agents\n\
           astmora-core plugins                                   List discovered plugins\n\
           astmora-core kernel-bench                              Run sealed 12-scenario offline kernel benchmark
           astmora-core harness-eval [--tier 1|2] [--suite smoke|full] [--model <m>] [--cases <csv>] [--surface lean|full] [--golden-dir <dir>] [--replays-dir <dir>] [--out <json>]
                                                                  Run dual-tier harness benchmark suite (Tier 1 offline / Tier 2 real-model)\n\
           astmora-core memory-bench [--scale N] [--queries N] [--churn N] [--live]\n\
                                                                  Run 7-scenario memory & endurance benchmark (or --live real-model eval)\n\
           astmora-core kernel-diagnose [--db <path>] [--window <N>]\n\
                                                                  Run 0-Token read-only kernel health diagnosis\n\
           astmora-core web <status|search|fetch> ...             Pure-Rust web/GitHub search & clean Markdown fetch\n\
           astmora-core trace <list|show|export-replay|diagnose> ...
                                                                  Inspect span trace timeline, diagnose pain points, & export replay\n\
           astmora-core blueprints [list|inspect|spawn] ...       List, inspect, and spawn specialist agent blueprints\n\
           astmora-core cred <list|inspect|set|delete|test|audit> Manage encrypted external credentials\n\
           astmora-core rpc                                       Headless JSONL RPC over stdin/stdout\n\n\
         PERMISSION MODES (--permission-mode / ASTMORA_PERMISSION_MODE):\n\
           read_only | workspace_write (default) | danger_full_access (--yolo)\n\n\
         ENV:\n\
           ASTMORA_WORKSPACE_ROOT / ASTMORA_NEXT_WORKSPACE_ROOT\n\
           ASTMORA_DATA_DIR       / ASTMORA_NEXT_DATA_DIR\n\
           ASTMORA_DB_PATH        / ASTMORA_NEXT_DB_PATH\n\
           ASTMORA_CAPABILITIES_DIR\n\
           ASTMORA_CORE_CAPABILITIES_DIR\n\
           ASTMORA_PERMISSION_MODE / ASTMORA_EXTRA_WRITABLE_DIRS / ASTMORA_SANDBOX_ENABLED"
    );
}

fn env_path(primary: &str, legacy: &str) -> Option<PathBuf> {
    std::env::var(primary)
        .or_else(|_| std::env::var(legacy))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub(crate) struct CoreBootstrap {
    pub runtime: Runtime,
    pub llm: LlmHub,
    reaper: tokio::task::JoinHandle<()>,
    scheduler: Option<tokio::task::JoinHandle<()>>,
    mcp_bridge: Option<tokio::task::JoinHandle<()>>,
}

impl CoreBootstrap {
    pub(crate) async fn shutdown(self) {
        if let Some(handle) = self.mcp_bridge {
            handle.abort();
        }
        if let Some(handle) = self.scheduler {
            handle.abort();
        }
        self.reaper.abort();
        let _ = self.runtime.stop_all();
        self.runtime.mcp().shutdown().await;
        self.llm.shutdown().await;
    }
}

fn load_env_file_if_present(path: &std::path::Path) {
    let Ok(content) = std::fs::read_to_string(path) else {
        return;
    };
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim).unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty() || std::env::var_os(key).is_some() {
            continue;
        }
        let mut val = v.trim();
        if val.len() >= 2
            && ((val.starts_with('"') && val.ends_with('"'))
                || (val.starts_with('\'') && val.ends_with('\'')))
        {
            val = &val[1..val.len() - 1];
        }
        std::env::set_var(key, val);
    }
}

fn load_default_env_files(workspace_root: &std::path::Path) {
    if std::env::var("ASTMORA_CORE_NO_AUTO_ENV")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
    {
        return;
    }
    load_env_file_if_present(&workspace_root.join(".env"));
    let cfg_dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    if let Some(dir) = cfg_dir {
        let astmora_cfg = dir.join("astmora");
        load_env_file_if_present(&astmora_cfg.join("core.env"));
        load_env_file_if_present(&astmora_cfg.join("server.env"));
    }
}

async fn boot_runtime(enable_scheduler: bool) -> CoreBootstrap {
    let workspace_root = env_path("ASTMORA_WORKSPACE_ROOT", "ASTMORA_NEXT_WORKSPACE_ROOT")
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    load_default_env_files(&workspace_root);
    let data_dir = env_path("ASTMORA_DATA_DIR", "ASTMORA_NEXT_DATA_DIR")
        .unwrap_or_else(|| workspace_root.join(".data"));
    let db_path = env_path("ASTMORA_DB_PATH", "ASTMORA_NEXT_DB_PATH")
        .unwrap_or_else(|| data_dir.join("astmora.db"));

    let paths = DataPaths::new(data_dir, db_path);
    let shared_db = open_shared_sqlite(paths.db_path()).expect("open shared astmora sqlite");
    let llm_store = LlmStore::from_shared(shared_db.clone())
        .ok()
        .or_else(|| LlmStore::open_in_memory().ok());
    let llm = LlmHub::from_env(llm_store).expect("initialize LlmHub");
    let reaper = llm.acp().spawn_idle_reaper();

    let agents = AgentStore::new(paths.clone());
    let (hub, builtin_specialists) = agents
        .ensure_builtin_agents_bootstrapped()
        .expect("bootstrap built-in system agents");
    let sessions = SessionStore::new(paths.clone());
    sessions
        .load_or_create_main(&hub.id)
        .await
        .expect("bootstrap intelligence-hub main session");
    for specialist in &builtin_specialists {
        sessions
            .load_or_create_main(&specialist.id)
            .await
            .expect("bootstrap builtin specialist main session");
    }

    let archive = ArchiveStore::from_shared(shared_db.clone()).expect("init archive schema");
    let memory =
        MemoryStore::from_shared(paths.clone(), shared_db.clone()).expect("init memory schema");
    let tasks =
        HubTaskStore::from_shared(paths.clone(), shared_db.clone()).expect("init hub_tasks schema");
    let schedules = ScheduleStore::from_shared(shared_db.clone()).expect("init schedules schema");
    let collab = CollabStore::from_shared(shared_db.clone()).expect("init collab schema");
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db)
        .expect("init credentials vault schema");
    let capabilities =
        CapabilityRegistry::discover_with_data_dir(&workspace_root, Some(paths.data_dir()));
    let compact_policy = CompactPolicy::from_env();

    let runtime = Runtime::from_llm_hub(
        &llm,
        agents,
        sessions,
        archive,
        memory,
        tasks,
        schedules,
        collab,
        capabilities,
        compact_policy,
        &workspace_root,
    )
    .with_credentials(credentials);
    if enable_scheduler {
        let _ = runtime.recover_on_startup().await;
    }
    let mcp_bridge = bridge::start_loopback_mcp_bridge(runtime.clone()).await;
    let scheduler = if enable_scheduler {
        Some(runtime.spawn_scheduler(SchedulerConfig::from_env()))
    } else {
        None
    };

    CoreBootstrap {
        runtime,
        llm,
        reaper,
        scheduler,
        mcp_bridge,
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "astmora_core=warn".into()),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match args.first().map(String::as_str) {
        Some(c) => c,
        None => {
            if io::stdin().is_terminal() && io::stdout().is_terminal() {
                "tui"
            } else {
                "help"
            }
        }
    };

    match cmd {
        "-h" | "--help" | "help" => {
            usage();
        }
        "kernel-bench" => {
            #[cfg(feature = "evals")]
            match astmora_core::runtime::run_sealed_kernel_bench().await {
                Ok(report) => {
                    println!("{}", serde_json::to_string_pretty(&report).unwrap());
                    if !report.all_passed {
                        std::process::exit(1);
                    }
                }
                Err(err) => {
                    eprintln!("kernel-bench error: {err}");
                    std::process::exit(1);
                }
            }
            #[cfg(not(feature = "evals"))]
            {
                eprintln!("astmora-core was compiled without the `evals` feature.");
                std::process::exit(2);
            }
        }
        "harness-eval" => {
            #[cfg(feature = "evals")]
            {
                let code = handle_harness_eval_command(&args).await;
                if code != 0 {
                    std::process::exit(code);
                }
            }
            #[cfg(not(feature = "evals"))]
            {
                eprintln!("astmora-core was compiled without the `evals` feature.");
                std::process::exit(2);
            }
        }
        "memory-bench" => {
            #[cfg(feature = "evals")]
            {
                let mut cfg = astmora_core::runtime::MemoryBenchConfig::default();
                let mut live_mode = false;
                let mut i = 1usize;
                while i < args.len() {
                    match args[i].as_str() {
                        "--live" => {
                            live_mode = true;
                            i += 1;
                        }
                        "--scale" if i + 1 < args.len() => {
                            if let Ok(v) = args[i + 1].parse::<usize>() {
                                cfg.scale_records = v.clamp(200, 50_000);
                            }
                            i += 2;
                        }
                        "--queries" if i + 1 < args.len() => {
                            if let Ok(v) = args[i + 1].parse::<usize>() {
                                cfg.query_iterations = v.clamp(20, 2_000);
                            }
                            i += 2;
                        }
                        "--churn" if i + 1 < args.len() => {
                            if let Ok(v) = args[i + 1].parse::<usize>() {
                                cfg.session_churn = v.clamp(20, 5_000);
                            }
                            i += 2;
                        }
                        _ => i += 1,
                    }
                }
                if live_mode {
                    match astmora_core::runtime::run_live_memory_cognitive_bench().await {
                        Ok(report) => {
                            println!("{}", serde_json::to_string_pretty(&report).unwrap());
                            if !report.all_passed {
                                std::process::exit(1);
                            }
                        }
                        Err(err) => {
                            eprintln!("memory-bench --live error: {err}");
                            std::process::exit(1);
                        }
                    }
                } else {
                    match astmora_core::runtime::run_memory_endurance_bench(cfg).await {
                        Ok(report) => {
                            println!("{}", serde_json::to_string_pretty(&report).unwrap());
                            if !report.all_passed {
                                std::process::exit(1);
                            }
                        }
                        Err(err) => {
                            eprintln!("memory-bench error: {err}");
                            std::process::exit(1);
                        }
                    }
                }
            }
            #[cfg(not(feature = "evals"))]
            {
                eprintln!("astmora-core was compiled without the `evals` feature.");
                std::process::exit(2);
            }
        }
        "kernel-diagnose" => {
            let mut db_override: Option<PathBuf> = None;
            let mut window: usize = 100;
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--db" if i + 1 < args.len() => {
                        db_override = Some(PathBuf::from(&args[i + 1]));
                        i += 2;
                    }
                    "--window" if i + 1 < args.len() => {
                        if let Ok(w) = args[i + 1].parse::<usize>() {
                            window = w.clamp(1, 2000);
                        }
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            let db_path = if let Some(p) = db_override {
                p
            } else {
                let ws_root = env_path("ASTMORA_WORKSPACE_ROOT", "ASTMORA_NEXT_WORKSPACE_ROOT")
                    .unwrap_or_else(|| {
                        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                    });
                let data_dir = env_path("ASTMORA_DATA_DIR", "ASTMORA_NEXT_DATA_DIR")
                    .unwrap_or_else(|| ws_root.join(".data"));
                env_path("ASTMORA_DB_PATH", "ASTMORA_NEXT_DB_PATH")
                    .unwrap_or_else(|| data_dir.join("astmora.db"))
            };
            if !db_path.is_file() {
                eprintln!("error: database not found at {}", db_path.display());
                std::process::exit(1);
            }
            match astmora_core::domain::ArchiveStore::diagnose_kernel_health_readonly(
                &db_path, window,
            ) {
                Ok(diag) => {
                    println!("{}", serde_json::to_string_pretty(&diag).unwrap());
                }
                Err(err) => {
                    eprintln!("kernel-diagnose error: {err}");
                    std::process::exit(1);
                }
            }
        }
        "tui" | "chat" => {
            let mut agent_id = HUB_AGENT_ID.to_owned();
            let mut model_override: Option<String> = None;
            let mut perm_override: Option<PermissionMode> = None;
            let mut i = if args.first().is_some_and(|a| a == "tui" || a == "chat") {
                1usize
            } else {
                0usize
            };
            while i < args.len() {
                match args[i].as_str() {
                    "--agent" | "-a" => {
                        if let Some(v) = args.get(i + 1) {
                            agent_id = v.clone();
                            i += 2;
                            continue;
                        }
                    }
                    "--model" | "-m" => {
                        if let Some(v) = args.get(i + 1) {
                            model_override = Some(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--permission-mode" => {
                        if let Some(v) = args.get(i + 1) {
                            match v.parse::<PermissionMode>() {
                                Ok(mode) => perm_override = Some(mode),
                                Err(err) => {
                                    eprintln!("error: {err}");
                                    std::process::exit(2);
                                }
                            }
                            i += 2;
                            continue;
                        }
                    }
                    "--yolo" | "--danger-full-access" => {
                        perm_override = Some(PermissionMode::DangerFullAccess);
                        i += 1;
                        continue;
                    }
                    _ => {}
                }
                i += 1;
            }
            #[cfg(feature = "tui")]
            {
                let boot = boot_runtime(true).await;
                let mut policy = boot.runtime.security_policy();
                if let Some(mode) = perm_override {
                    if mode == PermissionMode::DangerFullAccess {
                        policy = SecurityPolicy::danger_full_access();
                    } else {
                        policy.mode = mode;
                    }
                }
                policy.allow_interactive_approvals = true;
                boot.runtime.set_security_policy(policy);
                let res = tui::run_tui(
                    boot.runtime.clone(),
                    boot.llm.clone(),
                    agent_id,
                    model_override,
                )
                .await;
                boot.shutdown().await;
                if let Err(err) = res {
                    eprintln!("tui error: {err}");
                    std::process::exit(1);
                }
            }
            #[cfg(not(feature = "tui"))]
            {
                let _ = (agent_id, model_override, perm_override);
                eprintln!("astmora-core was compiled without the `tui` feature.");
                std::process::exit(2);
            }
        }
        "status" => {
            let boot = boot_runtime(false).await;
            let agents = boot.runtime.agents().list().unwrap_or_default();
            let plugins = boot.runtime.capabilities().list_plugins().unwrap_or_default();
            let blueprints = boot
                .runtime
                .capabilities()
                .list_blueprints()
                .unwrap_or_default();
            let catalog = boot.llm.catalog_snapshot(false).await;
            let payload = json!({
                "ok": true,
                "service": "astmora-core",
                "status": boot.runtime.runtime_status(),
                "security": {
                    "policy": boot.runtime.security_policy(),
                    "sandbox": boot.runtime.sandbox_status(),
                },
                "workspace_root": boot.runtime.workspace_root().display().to_string(),
                "capabilities_roots": boot
                    .runtime
                    .capabilities()
                    .all_roots()
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>(),
                "default_model": catalog.default_model,
                "agent_count": agents.len(),
                "plugin_count": plugins.len(),
                "blueprint_count": blueprints.len(),
                "agents": agents.iter().map(|a| &a.id).collect::<Vec<_>>(),
                "plugins": plugins.iter().map(|p| &p.id).collect::<Vec<_>>(),
                "blueprints": blueprints.iter().map(|b| &b.id).collect::<Vec<_>>(),
            });
            println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            boot.shutdown().await;
        }
        "agents" => {
            let boot = boot_runtime(false).await;
            let agents = boot.runtime.agents().list().unwrap_or_default();
            for a in agents {
                let role = if a.is_hub { "hub" } else { "agent" };
                println!(
                    "{:<24} {:<6} plugins={:?}  {}",
                    a.id, role, a.plugins, a.description
                );
            }
            boot.shutdown().await;
        }
        "plugins" => {
            let boot = boot_runtime(false).await;
            let plugins = boot.runtime.capabilities().list_plugins().unwrap_or_default();
            for p in plugins {
                println!(
                    "{:<20} v{:<7} skills={:<2} {}",
                    p.id,
                    if p.version.is_empty() {
                        "1.0.0"
                    } else {
                        &p.version
                    },
                    p.skill_count,
                    p.description
                );
            }
            boot.shutdown().await;
        }
        "cred" | "credentials" => {
            let boot = boot_runtime(false).await;
            let code = handle_cred_command(&args, &boot).await;
            boot.shutdown().await;
            if code != 0 {
                std::process::exit(code);
            }
        }
        "web" => {
            let sub = args.get(1).map(String::as_str).unwrap_or("status");
            let ws_root = env_path("ASTMORA_WORKSPACE_ROOT", "ASTMORA_NEXT_WORKSPACE_ROOT")
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            load_default_env_files(&ws_root);
            let data_dir = env_path("ASTMORA_DATA_DIR", "ASTMORA_NEXT_DATA_DIR")
                .unwrap_or_else(|| ws_root.join(".data"));
            let db_path = env_path("ASTMORA_DB_PATH", "ASTMORA_NEXT_DB_PATH")
                .unwrap_or_else(|| data_dir.join("astmora.db"));
            let ctx = astmora_core::runtime::WebRuntimeContext {
                db_path: db_path.is_file().then_some(db_path),
            };
            let code = match sub {
                "status" => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &astmora_core::runtime::inspect_web_providers(ctx.db_path.as_deref())
                        )
                        .unwrap()
                    );
                    0
                }
                "fetch" => {
                    let Some(url) = args.get(2) else {
                        eprintln!("usage: astmora-core web fetch <url> [--mode markdown|links|raw] [--max-chars N]");
                        std::process::exit(2);
                    };
                    let mut mode = "markdown".to_owned();
                    let mut max_chars: Option<u64> = None;
                    let mut i = 3usize;
                    while i < args.len() {
                        match args[i].as_str() {
                            "--mode" if i + 1 < args.len() => {
                                mode = args[i + 1].clone();
                                i += 2;
                            }
                            "--max-chars" if i + 1 < args.len() => {
                                max_chars = args[i + 1].parse::<u64>().ok();
                                i += 2;
                            }
                            _ => i += 1,
                        }
                    }
                    let mut payload = json!({ "url": url, "mode": mode });
                    if let Some(mc) = max_chars {
                        payload["max_chars"] = json!(mc);
                    }
                    match astmora_core::runtime::execute_web_fetch(&payload, &ctx, None).await {
                        Ok(out) => {
                            println!("{}", serde_json::to_string_pretty(&out).unwrap());
                            0
                        }
                        Err(e) => {
                            eprintln!("error: {e}");
                            1
                        }
                    }
                }
                "search" => {
                    let mut source = "web".to_owned();
                    let mut provider: Option<String> = None;
                    let mut sort: Option<String> = None;
                    let mut language: Option<String> = None;
                    let mut topic: Option<String> = None;
                    let mut limit: Option<u64> = None;
                    let mut q_parts = Vec::new();
                    let mut i = 2usize;
                    while i < args.len() {
                        match args[i].as_str() {
                            "--source" if i + 1 < args.len() => {
                                source = args[i + 1].clone();
                                i += 2;
                            }
                            "--github" => {
                                source = "github".to_owned();
                                i += 1;
                            }
                            "--provider" if i + 1 < args.len() => {
                                provider = Some(args[i + 1].clone());
                                i += 2;
                            }
                            "--sort" if i + 1 < args.len() => {
                                sort = Some(args[i + 1].clone());
                                i += 2;
                            }
                            "--language" if i + 1 < args.len() => {
                                language = Some(args[i + 1].clone());
                                i += 2;
                            }
                            "--topic" if i + 1 < args.len() => {
                                topic = Some(args[i + 1].clone());
                                i += 2;
                            }
                            "--limit" if i + 1 < args.len() => {
                                limit = args[i + 1].parse::<u64>().ok();
                                i += 2;
                            }
                            other => {
                                q_parts.push(other.to_owned());
                                i += 1;
                            }
                        }
                    }
                    let query = q_parts.join(" ");
                    if query.trim().is_empty() {
                        eprintln!("usage: astmora-core web search [--github|--source web] [--provider <p>] [--sort stars|updated] [--language <l>] [--topic <t>] [--limit N] <query>");
                        std::process::exit(2);
                    }
                    let mut payload = json!({ "query": query, "source": source });
                    if let Some(p) = provider {
                        payload["provider"] = json!(p);
                    }
                    if let Some(s) = sort {
                        payload["sort"] = json!(s);
                    }
                    if let Some(l) = language {
                        payload["language"] = json!(l);
                    }
                    if let Some(t) = topic {
                        payload["topic"] = json!(t);
                    }
                    if let Some(n) = limit {
                        payload["limit"] = json!(n);
                    }
                    match astmora_core::runtime::execute_web_search(&payload, &ctx, None).await {
                        Ok(out) => {
                            println!("{}", serde_json::to_string_pretty(&out).unwrap());
                            0
                        }
                        Err(e) => {
                            eprintln!("error: {e}");
                            1
                        }
                    }
                }
                other => {
                    eprintln!("unknown web subcommand `{other}` (expected status|search|fetch)");
                    2
                }
            };
            if code != 0 {
                std::process::exit(code);
            }
        }
        "blueprints" | "blueprint" => {
            let boot = boot_runtime(false).await;
            let sub = args.get(1).map(String::as_str).unwrap_or("list");
            let mut code = 0;
            match sub {
                "list" => {
                    for bp in boot.runtime.capabilities().list_blueprints().unwrap_or_default() {
                        println!(
                            "{:<24} v{:<7} plugins={:?}  {}",
                            bp.id, bp.version, bp.plugins, bp.description
                        );
                    }
                }
                "inspect" => {
                    let Some(id) = args.get(2).map(String::as_str) else {
                        eprintln!("usage: astmora-core blueprints inspect <blueprint_id>");
                        boot.shutdown().await;
                        std::process::exit(2);
                    };
                    match boot.runtime.capabilities().load_blueprint(id) {
                        Ok(Some(bp)) => println!("{}", serde_json::to_string_pretty(&bp).unwrap()),
                        Ok(None) => {
                            eprintln!("blueprint not found: {id}");
                            code = 1;
                        }
                        Err(e) => {
                            eprintln!("error loading blueprint `{id}`: {e}");
                            code = 1;
                        }
                    }
                }
                "spawn" => {
                    let Some(id) = args.get(2).map(String::as_str) else {
                        eprintln!("usage: astmora-core blueprints spawn <blueprint_id> [agent_id]");
                        boot.shutdown().await;
                        std::process::exit(2);
                    };
                    let custom_id = args.get(3).map(String::as_str);
                    match boot
                        .runtime
                        .spawn_agent_from_blueprint(id, custom_id, None)
                        .await
                    {
                        Ok(agent) => println!("{}", serde_json::to_string_pretty(&agent).unwrap()),
                        Err(e) => {
                            eprintln!("error spawning agent from `{id}`: {e}");
                            code = 1;
                        }
                    }
                }
                other => {
                    eprintln!("unknown blueprints subcommand `{other}` (expected list|inspect|spawn)");
                    code = 2;
                }
            }
            boot.shutdown().await;
            if code != 0 {
                std::process::exit(code);
            }
        }
        "attach" | "resume" => {
            let resume_history = cmd == "resume";
            let opts = attach::parse_attach_args(&args, resume_history);
            let code = attach::run_attach_command(opts).await;
            if code != 0 {
                std::process::exit(code);
            }
        }
        "trace" => {
            let boot = boot_runtime(false).await;
            let code = handle_trace_command(&args, &boot);
            boot.shutdown().await;
            if code != 0 {
                std::process::exit(code);
            }
        }
        "run" => {
            let mut agent_id = HUB_AGENT_ID.to_owned();
            let mut session_id = MAIN_SESSION_ID.to_owned();
            let mut model_override: Option<String> = None;
            let mut perm_override: Option<PermissionMode> = None;
            let mut wait_background = false;
            let mut wait_timeout_secs: Option<u64> = None;
            let mut tournament_arg: Option<String> = None;
            let mut plugins_arg: Vec<String> = Vec::new();
            let mut msg_parts = Vec::new();
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--agent" | "-a" => {
                        if let Some(v) = args.get(i + 1) {
                            agent_id = v.clone();
                            i += 2;
                            continue;
                        }
                    }
                    "--session" | "-s" => {
                        if let Some(v) = args.get(i + 1) {
                            session_id = v.clone();
                            i += 2;
                            continue;
                        }
                    }
                    "--model" | "-m" => {
                        if let Some(v) = args.get(i + 1) {
                            model_override = Some(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--permission-mode" => {
                        if let Some(v) = args.get(i + 1) {
                            match v.parse::<PermissionMode>() {
                                Ok(mode) => perm_override = Some(mode),
                                Err(err) => {
                                    eprintln!("error: {err}");
                                    std::process::exit(2);
                                }
                            }
                            i += 2;
                            continue;
                        }
                    }
                    "--yolo" | "--danger-full-access" => {
                        perm_override = Some(PermissionMode::DangerFullAccess);
                        i += 1;
                        continue;
                    }
                    "--wait" | "-w" => {
                        wait_background = true;
                        i += 1;
                        continue;
                    }
                    "--wait-timeout" => {
                        if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<u64>().ok()) {
                            wait_background = true;
                            wait_timeout_secs = Some(v.max(1));
                            i += 2;
                            continue;
                        }
                    }
                    "--tournament" => {
                        if let Some(v) = args.get(i + 1) {
                            tournament_arg = Some(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--plugins" => {
                        if let Some(v) = args.get(i + 1) {
                            for p in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                                plugins_arg.push(p.to_owned());
                            }
                            i += 2;
                            continue;
                        }
                    }
                    other => msg_parts.push(other.to_owned()),
                }
                i += 1;
            }
            let message = msg_parts.join(" ").trim().to_owned();
            if message.is_empty() {
                eprintln!("error: message is required");
                std::process::exit(2);
            }

            let boot = boot_runtime(false).await;
            if !plugins_arg.is_empty() {
                let mut merged = boot.runtime.extra_hook_plugins();
                for p in plugins_arg {
                    if !merged.contains(&p) {
                        merged.push(p);
                    }
                }
                boot.runtime.set_extra_hook_plugins(merged);
            }
            if let Some(mode) = perm_override {
                let mut policy = boot.runtime.security_policy();
                policy.mode = mode;
                if mode == PermissionMode::DangerFullAccess {
                    policy = SecurityPolicy::danger_full_access();
                }
                boot.runtime.set_security_policy(policy);
            }
            let bg_rx = if wait_background {
                Some(boot.runtime.subscribe_events())
            } else {
                None
            };
            let bg_phase = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let bg_printer = bg_rx.map(|mut brx| {
                let phase = bg_phase.clone();
                let root_agent = agent_id.clone();
                tokio::spawn(async move {
                    loop {
                        match brx.recv().await {
                            Ok(ev) => {
                                if !phase.load(std::sync::atomic::Ordering::Acquire) {
                                    continue;
                                }
                                match ev.event {
                                    RuntimeEvent::ToolStart { name, .. } => {
                                        eprintln!("[bg:{}:tool:start] {name}", ev.agent_id);
                                    }
                                    RuntimeEvent::ToolResult { name, ok, .. } => {
                                        eprintln!(
                                            "[bg:{}:tool:{}] {name}",
                                            ev.agent_id,
                                            if ok { "ok" } else { "err" }
                                        );
                                    }
                                    RuntimeEvent::HubDelegationFinished {
                                        task_id,
                                        target_agent_id,
                                        ok,
                                        ..
                                    } => {
                                        eprintln!(
                                            "[bg:delegation:{}] {target_agent_id} ({task_id})",
                                            if ok { "done" } else { "err" }
                                        );
                                    }
                                    RuntimeEvent::SessionFinished { session_id, ok, .. } => {
                                        eprintln!(
                                            "[bg:{}:fork:{}] {session_id}",
                                            ev.agent_id,
                                            if ok { "done" } else { "err" }
                                        );
                                    }
                                    RuntimeEvent::Done {
                                        agent_id: done_agent,
                                        content,
                                        ..
                                    } if done_agent == root_agent && !content.trim().is_empty() => {
                                        println!("\n{content}");
                                    }
                                    _ => {}
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                })
            });

            let (tx, mut rx) = mpsc::unbounded_channel::<RuntimeEvent>();
            let printer = tokio::spawn(async move {
                let mut printed_delta = false;
                while let Some(ev) = rx.recv().await {
                    match ev {
                        RuntimeEvent::ContentDelta { delta, .. } => {
                            print!("{delta}");
                            let _ = io::stdout().flush();
                            printed_delta = true;
                        }
                        RuntimeEvent::ToolStart { name, .. } => {
                            eprintln!("[tool:start] {name}");
                        }
                        RuntimeEvent::ToolResult { name, ok, .. } => {
                            eprintln!("[tool:{}] {name}", if ok { "ok" } else { "err" });
                        }
                        RuntimeEvent::SecurityBlocked {
                            tool_name,
                            risk,
                            reason,
                            ..
                        } => {
                            eprintln!("[security:blocked:{risk}] {tool_name}: {reason}");
                        }
                        _ => {}
                    }
                }
                printed_delta
            });

            let tournament_mode = TournamentMode::from_env_or_arg(tournament_arg.as_deref());
            let result = run_turn_with_tournament(
                &boot.runtime,
                TurnRequest {
                    agent_id: agent_id.clone(),
                    session_id,
                    message,
                    images: Vec::new(),
                    model_override,
                },
                tournament_mode,
                Some(tx),
            )
            .await
            .map(|(outcome, _summary)| outcome);
            let printed_delta = printer.await.unwrap_or(false);
            let mut exit_code = 0i32;
            match result {
                Ok(outcome) => {
                    if !printed_delta && !outcome.content.is_empty() {
                        println!("{}", outcome.content);
                    } else if printed_delta {
                        println!();
                    }
                    if wait_background && !boot.runtime.runtime_status().idle_for_upgrade {
                        bg_phase.store(true, std::sync::atomic::Ordering::Release);
                        eprintln!("[wait] waiting for background forks/delegations to settle...");
                        let timeout = wait_timeout_secs.map(std::time::Duration::from_secs);
                        let settled = boot.runtime.wait_until_idle(timeout).await;
                        if !settled {
                            eprintln!("[wait] timed out before all background tasks settled");
                            exit_code = 124;
                        }
                    }
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    exit_code = 1;
                }
            }
            if let Some(handle) = bg_printer {
                handle.abort();
            }
            boot.shutdown().await;
            if exit_code != 0 {
                std::process::exit(exit_code);
            }
        }
        "rpc" => {
            let boot = boot_runtime(true).await;
            let stdin = io::stdin();
            for line in stdin.lock().lines() {
                let Ok(raw) = line else {
                    break;
                };
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
                    println!("{}", json!({"type": "error", "error": "invalid json line"}));
                    continue;
                };
                let req_id = req.get("id").cloned().unwrap_or(Value::Null);
                let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

                let resp = match method {
                    "status" => json!({
                        "id": req_id,
                        "ok": true,
                        "result": boot.runtime.runtime_status(),
                    }),
                    "security.get" => json!({
                        "id": req_id,
                        "ok": true,
                        "result": {
                            "policy": boot.runtime.security_policy(),
                            "sandbox": boot.runtime.sandbox_status(),
                            "project_policy_path": boot.runtime.project_policy_path(),
                            "loaded_files": boot.runtime.policy_loaded_files(),
                            "hooks": boot.runtime.project_hooks(),
                        },
                    }),
                    "security.reload" => {
                        let loaded = boot.runtime.reload_project_policy();
                        json!({
                            "id": req_id,
                            "ok": true,
                            "result": loaded,
                        })
                    }
                    "security.set_mode" => {
                        let raw_mode = params.get("mode").and_then(Value::as_str).unwrap_or("");
                        match raw_mode.parse::<PermissionMode>() {
                            Ok(mode) => {
                                let mut policy = boot.runtime.security_policy();
                                if mode == PermissionMode::DangerFullAccess {
                                    policy = SecurityPolicy::danger_full_access();
                                } else {
                                    policy.mode = mode;
                                    policy.protect_runtime_data = true;
                                    policy.protect_sensitive_paths = true;
                                    policy.enable_os_sandbox = true;
                                }
                                boot.runtime.set_security_policy(policy.clone());
                                json!({ "id": req_id, "ok": true, "result": policy })
                            }
                            Err(err) => json!({ "id": req_id, "ok": false, "error": err }),
                        }
                    }
                    "approvals.list" => json!({
                        "id": req_id,
                        "ok": true,
                        "result": boot.runtime.list_pending_approvals(),
                    }),
                    "approvals.resolve" => {
                        let approval_id = params
                            .get("approval_id")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let decision = match params
                            .get("decision")
                            .and_then(Value::as_str)
                            .unwrap_or("deny")
                        {
                            "allow_once" => ApprovalDecision::AllowOnce,
                            "allow_session" => ApprovalDecision::AllowSession,
                            "allow_project" | "project" | "always" => {
                                ApprovalDecision::AllowProject
                            }
                            "downgrade" => ApprovalDecision::Downgrade {
                                reason: params
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned),
                            },
                            _ => ApprovalDecision::Deny {
                                reason: params
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned),
                            },
                        };
                        match boot.runtime.resolve_approval_checked(approval_id, decision) {
                            Ok(delivered) => json!({
                                "id": req_id,
                                "ok": true,
                                "result": { "delivered": delivered }
                            }),
                            Err(err) => json!({
                                "id": req_id,
                                "ok": false,
                                "error": err
                            }),
                        }
                    }
                    "agents.list" => match boot.runtime.agents().list() {
                        Ok(agents) => json!({ "id": req_id, "ok": true, "result": agents }),
                        Err(e) => json!({ "id": req_id, "ok": false, "error": e.to_string() }),
                    },
                    "capabilities.list" => match boot.runtime.capabilities().list_plugins() {
                        Ok(plugins) => json!({ "id": req_id, "ok": true, "result": plugins }),
                        Err(e) => json!({ "id": req_id, "ok": false, "error": e.to_string() }),
                    },
                    "blueprints.list" => match boot.runtime.capabilities().list_blueprints() {
                        Ok(bps) => json!({ "id": req_id, "ok": true, "result": bps }),
                        Err(e) => json!({ "id": req_id, "ok": false, "error": e.to_string() }),
                    },
                    "agent.spawn" => {
                        let blueprint_id = params
                            .get("blueprint_id")
                            .or_else(|| params.get("blueprint"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let custom_id = params.get("id").and_then(Value::as_str);
                        let custom_name = params.get("name").and_then(Value::as_str);
                        match boot
                            .runtime
                            .spawn_agent_from_blueprint(blueprint_id, custom_id, custom_name)
                            .await
                        {
                            Ok(agent) => json!({ "id": req_id, "ok": true, "result": agent }),
                            Err(e) => json!({ "id": req_id, "ok": false, "error": e.to_string() }),
                        }
                    }
                    "checkpoints.list" => {
                        let agent_id = params
                            .get("agent_id")
                            .and_then(Value::as_str)
                            .unwrap_or(HUB_AGENT_ID);
                        let session_id = params
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or(MAIN_SESSION_ID);
                        let cps = boot.runtime.list_checkpoints(agent_id, session_id);
                        json!({ "id": req_id, "ok": true, "result": cps })
                    }
                    "checkpoints.rewind" => {
                        let agent_id = params
                            .get("agent_id")
                            .and_then(Value::as_str)
                            .unwrap_or(HUB_AGENT_ID);
                        let session_id = params
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or(MAIN_SESSION_ID);
                        let checkpoint_id = params.get("checkpoint_id").and_then(Value::as_str);
                        let rewind_chat = params
                            .get("rewind_chat")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        match boot
                            .runtime
                            .rewind_to_checkpoint(agent_id, session_id, checkpoint_id, rewind_chat)
                            .await
                        {
                            Ok(report) => json!({ "id": req_id, "ok": true, "result": report }),
                            Err(e) => json!({ "id": req_id, "ok": false, "error": e.to_string() }),
                        }
                    }
                    "session.tree" => {
                        let agent_id = params
                            .get("agent_id")
                            .and_then(Value::as_str)
                            .unwrap_or(HUB_AGENT_ID);
                        let session_id = params
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or(MAIN_SESSION_ID);
                        match boot.runtime.list_session_tree(agent_id, session_id).await {
                            Ok(branches) => json!({ "id": req_id, "ok": true, "result": branches }),
                            Err(e) => json!({ "id": req_id, "ok": false, "error": e.to_string() }),
                        }
                    }
                    "session.branch" => {
                        let agent_id = params
                            .get("agent_id")
                            .and_then(Value::as_str)
                            .unwrap_or(HUB_AGENT_ID);
                        let session_id = params
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or(MAIN_SESSION_ID);
                        let fork_seq = params.get("fork_seq").and_then(Value::as_i64).unwrap_or(0);
                        let label = params.get("label").and_then(Value::as_str);
                        let carry_summary = params
                            .get("carry_summary")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        match boot
                            .runtime
                            .branch_session_tree(agent_id, session_id, fork_seq, label, carry_summary)
                            .await
                        {
                            Ok(res) => json!({ "id": req_id, "ok": true, "result": res }),
                            Err(e) => json!({ "id": req_id, "ok": false, "error": e.to_string() }),
                        }
                    }
                    "session.switch_branch" => {
                        let agent_id = params
                            .get("agent_id")
                            .and_then(Value::as_str)
                            .unwrap_or(HUB_AGENT_ID);
                        let session_id = params
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or(MAIN_SESSION_ID);
                        let branch_id = params
                            .get("branch_id")
                            .and_then(Value::as_str)
                            .unwrap_or("main");
                        let restore_files = params
                            .get("restore_files")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        match boot
                            .runtime
                            .switch_session_tree_branch(agent_id, session_id, branch_id, restore_files)
                            .await
                        {
                            Ok(res) => json!({ "id": req_id, "ok": true, "result": res }),
                            Err(e) => json!({ "id": req_id, "ok": false, "error": e.to_string() }),
                        }
                    }
                    "runtime.wait_idle" => {
                        let timeout = params
                            .get("timeout_secs")
                            .and_then(Value::as_u64)
                            .map(|s| std::time::Duration::from_secs(s.max(1)));
                        let mut brx = boot.runtime.subscribe_events();
                        let ev_id = req_id.clone();
                        let streamer = tokio::spawn(async move {
                            loop {
                                match brx.recv().await {
                                    Ok(ev) => {
                                        println!(
                                            "{}",
                                            json!({
                                                "type": "broadcast",
                                                "id": ev_id,
                                                "agent_id": ev.agent_id,
                                                "event": ev.event,
                                            })
                                        );
                                    }
                                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                        continue
                                    }
                                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                                }
                            }
                        });
                        let idle = boot.runtime.wait_until_idle(timeout).await;
                        streamer.abort();
                        json!({
                            "id": req_id,
                            "ok": true,
                            "result": {
                                "idle": idle,
                                "status": boot.runtime.runtime_status(),
                            }
                        })
                    }
                    "session.stop" => {
                        let agent_id = params
                            .get("agent_id")
                            .and_then(Value::as_str)
                            .unwrap_or(HUB_AGENT_ID);
                        let session_id = params
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or(MAIN_SESSION_ID);
                        let stopped = boot.runtime.stop(agent_id, session_id);
                        json!({ "id": req_id, "ok": true, "result": { "stopped": stopped } })
                    }
                    "steer" | "turn.steer" => {
                        let agent_id = params
                            .get("agent_id")
                            .and_then(Value::as_str)
                            .unwrap_or(HUB_AGENT_ID);
                        let session_id = params
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or(MAIN_SESSION_ID);
                        let message = params.get("message").and_then(Value::as_str).unwrap_or("");
                        let pending_count =
                            boot.runtime
                                .steer(agent_id, session_id, message, Vec::new());
                        json!({
                            "id": req_id,
                            "ok": true,
                            "result": {
                                "queued": pending_count > 0,
                                "queue_len": pending_count
                            }
                        })
                    }
                    "turn.run" => {
                        let agent_id = params
                            .get("agent_id")
                            .and_then(Value::as_str)
                            .unwrap_or(HUB_AGENT_ID)
                            .to_owned();
                        let session_id = params
                            .get("session_id")
                            .and_then(Value::as_str)
                            .unwrap_or(MAIN_SESSION_ID)
                            .to_owned();
                        let message = params
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let model_override = params
                            .get("model")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        let wait_background = params
                            .get("wait_background")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let wait_timeout = params
                            .get("wait_timeout_secs")
                            .and_then(Value::as_u64)
                            .map(|s| std::time::Duration::from_secs(s.max(1)));
                        let (tx, mut rx) = mpsc::unbounded_channel::<RuntimeEvent>();
                        let ev_id = req_id.clone();
                        let ev_printer = tokio::spawn(async move {
                            while let Some(ev) = rx.recv().await {
                                println!(
                                    "{}",
                                    json!({ "type": "event", "id": ev_id, "event": ev })
                                );
                            }
                        });
                        let res = boot
                            .runtime
                            .run_turn(
                                TurnRequest {
                                    agent_id,
                                    session_id,
                                    message,
                                    images: Vec::new(),
                                    model_override,
                                },
                                Some(tx),
                            )
                            .await;
                        let _ = ev_printer.await;
                        let background_settled = if wait_background
                            && res.is_ok()
                            && !boot.runtime.runtime_status().idle_for_upgrade
                        {
                            let mut brx = boot.runtime.subscribe_events();
                            let bg_id = req_id.clone();
                            let bg_streamer = tokio::spawn(async move {
                                loop {
                                    match brx.recv().await {
                                        Ok(ev) => {
                                            println!(
                                                "{}",
                                                json!({
                                                    "type": "broadcast",
                                                    "id": bg_id,
                                                    "agent_id": ev.agent_id,
                                                    "event": ev.event,
                                                })
                                            );
                                        }
                                        Err(tokio::sync::broadcast::error::RecvError::Lagged(
                                            _,
                                        )) => continue,
                                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                            break
                                        }
                                    }
                                }
                            });
                            let settled = boot.runtime.wait_until_idle(wait_timeout).await;
                            bg_streamer.abort();
                            Some(settled)
                        } else if wait_background {
                            Some(true)
                        } else {
                            None
                        };
                        match res {
                            Ok(outcome) => json!({
                                "id": req_id,
                                "ok": true,
                                "result": {
                                    "agent_id": outcome.agent_id,
                                    "session_id": outcome.session_id,
                                    "assistant_seq": outcome.assistant_seq,
                                    "content": outcome.content,
                                    "background_settled": background_settled,
                                }
                            }),
                            Err(e) => json!({ "id": req_id, "ok": false, "error": e.to_string() }),
                        }
                    }
                    other => json!({
                        "id": req_id,
                        "ok": false,
                        "error": format!("unknown rpc method: {other}")
                    }),
                };
                println!("{resp}");
            }
            boot.shutdown().await;
        }
        other => {
            eprintln!("unknown subcommand: {other}");
            usage();
            std::process::exit(2);
        }
    }
}

async fn handle_cred_command(args: &[String], boot: &CoreBootstrap) -> i32 {
    let sub = args.get(1).map(String::as_str).unwrap_or("list");
    let store = boot.runtime.credentials();
    match sub {
        "list" | "ls" => {
            let mut filter = CredentialFilter {
                include_disabled: true,
                ..Default::default()
            };
            let mut i = 2usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--system" => {
                        if let Some(v) = args.get(i + 1) {
                            filter.system = Some(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--kind" => {
                        if let Some(v) = args.get(i + 1) {
                            match CredentialKind::parse(v) {
                                Ok(k) => filter.kind = Some(k),
                                Err(e) => {
                                    eprintln!("error: {e}");
                                    return 2;
                                }
                            }
                            i += 2;
                            continue;
                        }
                    }
                    "--query" | "-q" => {
                        if let Some(v) = args.get(i + 1) {
                            filter.query = Some(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            match store.list_views(&filter) {
                Ok((items, summary)) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "ok": true,
                            "summary": summary,
                            "credentials": items,
                        }))
                        .unwrap()
                    );
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "inspect" | "get" => {
            let Some(id) = args.get(2).map(String::as_str) else {
                eprintln!("usage: astmora-core cred inspect <id>");
                return 2;
            };
            match store.get_view(id) {
                Ok(Some(view)) => {
                    println!("{}", serde_json::to_string_pretty(&view).unwrap());
                    0
                }
                Ok(None) => {
                    eprintln!("error: credential not found: {id}");
                    1
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "set" | "save" => {
            let Some(id) = args.get(2).map(String::as_str) else {
                eprintln!(
                    "usage: astmora-core cred set <id> [--name <n>] [--kind <k>] [--system <s>] [--base-url <u>] [--scope <sc>] [--secret k=v]... [--public k=v]... [--env field=ENV_VAR]... [--host <h>]... [--approval]"
                );
                return 2;
            };
            let mut req = UpsertCredentialRequest {
                id: id.to_owned(),
                merge_secrets: true,
                created_by: Some("cli".to_owned()),
                ..Default::default()
            };
            let mut secrets = std::collections::BTreeMap::new();
            let mut public_fields = std::collections::BTreeMap::new();
            let mut env_mapping = std::collections::BTreeMap::new();
            let mut allowed_hosts = Vec::new();
            let mut tags = Vec::new();

            let mut i = 3usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--name" => {
                        if let Some(v) = args.get(i + 1) {
                            req.name = Some(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--kind" => {
                        if let Some(v) = args.get(i + 1) {
                            match CredentialKind::parse(v) {
                                Ok(k) => req.kind = Some(k),
                                Err(e) => {
                                    eprintln!("error: {e}");
                                    return 2;
                                }
                            }
                            i += 2;
                            continue;
                        }
                    }
                    "--system" => {
                        if let Some(v) = args.get(i + 1) {
                            req.system = Some(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--base-url" => {
                        if let Some(v) = args.get(i + 1) {
                            req.base_url = Some(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--description" => {
                        if let Some(v) = args.get(i + 1) {
                            req.description = Some(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--scope" => {
                        if let Some(v) = args.get(i + 1) {
                            match CredentialScope::parse(v) {
                                Ok(s) => req.scope = Some(s),
                                Err(e) => {
                                    eprintln!("error: {e}");
                                    return 2;
                                }
                            }
                            i += 2;
                            continue;
                        }
                    }
                    "--secret" | "-s" => {
                        if let Some(v) = args.get(i + 1) {
                            if let Some((k, val)) = v.split_once('=') {
                                secrets.insert(k.trim().to_owned(), val.to_owned());
                            } else {
                                eprintln!("error: --secret expects KEY=VALUE");
                                return 2;
                            }
                            i += 2;
                            continue;
                        }
                    }
                    "--public" | "-p" => {
                        if let Some(v) = args.get(i + 1) {
                            if let Some((k, val)) = v.split_once('=') {
                                public_fields.insert(k.trim().to_owned(), val.to_owned());
                            } else {
                                eprintln!("error: --public expects KEY=VALUE");
                                return 2;
                            }
                            i += 2;
                            continue;
                        }
                    }
                    "--env" | "-e" => {
                        if let Some(v) = args.get(i + 1) {
                            if let Some((k, val)) = v.split_once('=') {
                                env_mapping.insert(k.trim().to_owned(), val.trim().to_owned());
                            } else {
                                eprintln!("error: --env expects FIELD=ENV_VAR");
                                return 2;
                            }
                            i += 2;
                            continue;
                        }
                    }
                    "--host" => {
                        if let Some(v) = args.get(i + 1) {
                            allowed_hosts.push(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--tag" => {
                        if let Some(v) = args.get(i + 1) {
                            tags.push(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--approval" => {
                        req.require_approval = Some(true);
                        i += 1;
                        continue;
                    }
                    _ => {}
                }
                i += 1;
            }
            if !secrets.is_empty() {
                req.secrets = Some(secrets);
            }
            if !public_fields.is_empty() {
                req.public_fields = Some(public_fields);
            }
            if !env_mapping.is_empty() {
                req.env_mapping = Some(env_mapping);
            }
            if !allowed_hosts.is_empty() {
                req.allowed_hosts = Some(allowed_hosts);
            }
            if !tags.is_empty() {
                req.tags = Some(tags);
            }
            match store.upsert(req) {
                Ok(view) => {
                    let _ = store.record_usage(
                        &view.id,
                        "cli",
                        "",
                        "save",
                        &view.system,
                        true,
                        "saved via CLI",
                        false,
                    );
                    println!("{}", serde_json::to_string_pretty(&view).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "delete" | "rm" => {
            let Some(id) = args.get(2).map(String::as_str) else {
                eprintln!("usage: astmora-core cred delete <id>");
                return 2;
            };
            match store.delete(id) {
                Ok(true) => {
                    let _ = store.record_usage(
                        id,
                        "cli",
                        "",
                        "delete",
                        id,
                        true,
                        "deleted via CLI",
                        false,
                    );
                    println!("{}", json!({ "ok": true, "deleted": id }));
                    0
                }
                Ok(false) => {
                    eprintln!("error: credential not found: {id}");
                    1
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "test" => {
            let Some(id) = args.get(2).map(String::as_str) else {
                eprintln!("usage: astmora-core cred test <id> [path_or_url]");
                return 2;
            };
            let path_or_url = args.get(3).map(String::as_str);
            match boot
                .runtime
                .test_credential_http(id, None, path_or_url, 15)
                .await
            {
                Ok(val) => {
                    println!("{}", serde_json::to_string_pretty(&val).unwrap());
                    if val.get("ok").and_then(Value::as_bool) == Some(true) {
                        0
                    } else {
                        1
                    }
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "audit" => {
            let target = args.get(2).map(String::as_str);
            match store.list_audit_logs(target, 50) {
                Ok(logs) => {
                    println!("{}", serde_json::to_string_pretty(&logs).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        other => {
            eprintln!(
                "unknown cred subcommand: {other} (expected list|inspect|set|delete|test|audit)"
            );
            2
        }
    }
}

fn handle_trace_command(args: &[String], boot: &CoreBootstrap) -> i32 {
    let sub = args.get(1).map(String::as_str).unwrap_or("list");
    let mut agent_id = HUB_AGENT_ID.to_owned();
    let mut session_id = MAIN_SESSION_ID.to_owned();
    let mut trace_id: Option<String> = None;
    let mut limit: usize = 200;
    let mut days: i64 = 7;
    let mut out_path: Option<PathBuf> = None;

    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "--agent" | "-a" => {
                if let Some(v) = args.get(i + 1) {
                    agent_id = v.clone();
                    i += 2;
                    continue;
                }
            }
            "--session" | "-s" => {
                if let Some(v) = args.get(i + 1) {
                    session_id = v.clone();
                    i += 2;
                    continue;
                }
            }
            "--trace" | "-t" => {
                if let Some(v) = args.get(i + 1) {
                    trace_id = Some(v.clone());
                    i += 2;
                    continue;
                }
            }
            "--limit" | "-n" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                    limit = v.clamp(1, 2000);
                    i += 2;
                    continue;
                }
            }
            "--days" | "-d" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<i64>().ok()) {
                    days = v.clamp(1, 90);
                    i += 2;
                    continue;
                }
            }
            "--out" | "-o" => {
                if let Some(v) = args.get(i + 1) {
                    out_path = Some(PathBuf::from(v));
                    i += 2;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    match sub {
        "list" | "show" => {
            if let Some(tid) = trace_id.as_deref() {
                match boot.runtime.archive().list_trace_spans_by_trace(tid) {
                    Ok(spans) => {
                        println!("{}", serde_json::to_string_pretty(&spans).unwrap());
                        0
                    }
                    Err(e) => {
                        eprintln!("error: {e}");
                        1
                    }
                }
            } else {
                let summary =
                    boot.runtime
                        .archive()
                        .summarize_session_trace(&agent_id, &session_id, limit);
                let spans = boot
                    .runtime
                    .archive()
                    .list_trace_spans(&agent_id, &session_id, limit);
                match (summary, spans) {
                    (Ok(summary), Ok(spans)) => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "summary": summary,
                                "spans": spans,
                            }))
                            .unwrap()
                        );
                        0
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        eprintln!("error: {e}");
                        1
                    }
                }
            }
        }
        "export-replay" | "replay" => {
            let model_hint = boot
                .runtime
                .agents()
                .get(&agent_id)
                .ok()
                .and_then(|a| a.model);
            match boot.runtime.archive().export_sanitized_replay(
                &agent_id,
                &session_id,
                model_hint.as_deref(),
                limit,
            ) {
                Ok(bundle) => {
                    let body = serde_json::to_string_pretty(&bundle).unwrap();
                    if let Some(path) = out_path {
                        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if let Err(e) = std::fs::write(&path, format!("{body}\n")) {
                            eprintln!("error writing {}: {e}", path.display());
                            return 1;
                        }
                        println!(
                            "{}",
                            json!({ "ok": true, "path": path, "spans": bundle.spans.len() })
                        );
                    } else {
                        println!("{body}");
                    }
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "diagnose" => {
            let sess_limit = if limit == 200 { 20 } else { limit.min(50) };
            match boot
                .runtime
                .archive()
                .diagnose_trace_pain_points(days, sess_limit)
            {
                Ok(report) => {
                    println!("{}", serde_json::to_string_pretty(&report).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        other => {
            eprintln!(
                "unknown trace subcommand `{other}` (expected list|show|export-replay|diagnose)"
            );
            2
        }
    }
}

#[cfg(feature = "evals")]
async fn handle_harness_eval_command(args: &[String]) -> i32 {
    use astmora_core::runtime::{
        run_harness_eval, EvalSuiteScope, HarnessEvalOptions, ToolSurfaceMode,
    };

    let mut opts = HarnessEvalOptions::default();
    let mut out_path: Option<PathBuf> = None;
    let mut allow_partial = false;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--tier" if i + 1 < args.len() => {
                match args[i + 1].parse::<u8>() {
                    Ok(t) => opts.tier = t,
                    Err(_) => {
                        eprintln!("invalid --tier `{}` (expected 1 or 2)", args[i + 1]);
                        return 2;
                    }
                }
                i += 2;
                continue;
            }
            "--suite" if i + 1 < args.len() => {
                match EvalSuiteScope::parse(&args[i + 1]) {
                    Ok(s) => opts.suite = s,
                    Err(e) => {
                        eprintln!("error: {e}");
                        return 2;
                    }
                }
                i += 2;
                continue;
            }
            "--model" | "-m" if i + 1 < args.len() => {
                let m = args[i + 1].trim().to_owned();
                if !m.is_empty() {
                    opts.model = Some(m);
                }
                i += 2;
                continue;
            }
            "--cases" if i + 1 < args.len() => {
                for part in args[i + 1].split(',') {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() {
                        opts.case_ids.push(trimmed.to_owned());
                    }
                }
                i += 2;
                continue;
            }
            "--surface" if i + 1 < args.len() => {
                opts.surface = match args[i + 1].trim().to_ascii_lowercase().as_str() {
                    "full" => ToolSurfaceMode::Full,
                    _ => ToolSurfaceMode::Lean,
                };
                i += 2;
                continue;
            }
            "--golden-dir" if i + 1 < args.len() => {
                opts.golden_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
                continue;
            }
            "--replays-dir" if i + 1 < args.len() => {
                opts.replays_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
                continue;
            }
            "--out" | "-o" if i + 1 < args.len() => {
                out_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
                continue;
            }
            "--allow-partial" => {
                allow_partial = true;
            }
            _ => {}
        }
        i += 1;
    }

    match run_harness_eval(&opts).await {
        Ok(report) => {
            let body = serde_json::to_string_pretty(&report).unwrap();
            if let Some(ref p) = out_path {
                if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Err(e) = std::fs::write(p, format!("{body}\n")) {
                    eprintln!("failed writing {}: {e}", p.display());
                    return 1;
                }
            }
            println!("{body}");
            if report.all_passed() || allow_partial {
                0
            } else {
                1
            }
        }
        Err(e) => {
            eprintln!("harness-eval error: {e}");
            1
        }
    }
}
