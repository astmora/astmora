use std::path::PathBuf;

use clap::Parser;
use tracing_subscriber::EnvFilter;

use astmora_pm::{http::build_router, store::PmStore, AppState, PmConfig};

#[derive(Debug, Parser)]
#[command(name = "astmora-pm", about = "Astmora unified project management plugin service")]
struct Cli {
    #[arg(long, env = "ASTMORA_PM_BIND")]
    bind: Option<String>,

    #[arg(long, env = "ASTMORA_PM_DB")]
    db: Option<PathBuf>,

    #[arg(long, env = "ASTMORA_PM_PUBLIC_URL")]
    public_url: Option<String>,

    #[arg(long, env = "ASTMORA_PM_TOKEN")]
    token: Option<String>,

    #[arg(long, env = "ASTMORA_SERVER_URL")]
    astmora_url: Option<String>,

    #[arg(long, env = "ASTMORA_PM_EVENT_SECRET")]
    event_secret: Option<String>,

    #[arg(long, env = "ASTMORA_APP_SSO_SECRET")]
    sso_secret: Option<String>,

    #[arg(long, env = "ASTMORA_PM_DEFAULT_AGENT")]
    default_agent: Option<String>,

    /// Populate sample starter project data when the database has no projects yet.
    #[arg(long, env = "ASTMORA_PM_SEED_DEMO", default_value_t = false)]
    seed_demo: bool,
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn env_bool(key: &str) -> Option<bool> {
    let val = env_non_empty(key)?.to_ascii_lowercase();
    match val.as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("astmora_pm=info,tower_http=info")),
        )
        .init();

    let cli = Cli::parse();

    // Seamlessly honor standard Astmora Managed Plugin Runtime environment variables
    // (`ASTMORA_PLUGIN_PORT`, `ASTMORA_PLUGIN_DATA_DIR`, `ASTMORA_PLUGIN_CFG_*`, Vault secrets)
    // as well as standalone CLI/env overrides.
    let bind = cli
        .bind
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env_non_empty("ASTMORA_PLUGIN_PORT").map(|p| format!("127.0.0.1:{p}")))
        .unwrap_or_else(|| "127.0.0.1:9100".to_owned());

    let db = cli
        .db
        .or_else(|| env_non_empty("ASTMORA_PLUGIN_DATA_DIR").map(|d| PathBuf::from(d).join("pm.db")))
        .unwrap_or_else(|| PathBuf::from(".astmora-pm/data.db"));

    let default_agent = cli
        .default_agent
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env_non_empty("ASTMORA_PLUGIN_CFG_DEFAULT_AGENT"))
        .unwrap_or_else(|| "intelligence-hub".to_owned());

    let event_secret = cli
        .event_secret
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env_non_empty("ASTMORA_PLUGIN_ASTMORA_PM_EVENT_SECRET"));

    let seed_demo = cli.seed_demo || env_bool("ASTMORA_PLUGIN_CFG_SEED_DEMO").unwrap_or(false);

    let store = PmStore::open(&db)?;
    if seed_demo {
        store.seed_demo_if_empty()?;
    }

    let config = PmConfig {
        bind: bind.clone(),
        db_path: db,
        public_url: cli.public_url.filter(|s| !s.trim().is_empty()),
        token: cli.token.filter(|s| !s.trim().is_empty()),
        astmora_url: cli.astmora_url.filter(|s| !s.trim().is_empty()),
        event_secret,
        sso_secret: cli.sso_secret.filter(|s| !s.trim().is_empty()),
        default_agent_id: default_agent,
    };

    let state = AppState::new(store, config);
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!("astmora-pm listening on http://{}", bind);
    tracing::info!("manifest: http://{}/.well-known/astmora-plugin.json", bind);
    tracing::info!("web ui:   http://{}/ui", bind);
    tracing::info!("mcp:      http://{}/mcp", bind);
    tracing::info!("rpc:      http://{}/rpc", bind);

    axum::serve(listener, app).await?;
    Ok(())
}
