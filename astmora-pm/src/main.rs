use std::path::PathBuf;

use clap::Parser;
use tracing_subscriber::EnvFilter;

use astmora_pm::{http::build_router, store::PmStore, AppState, PmConfig};

#[derive(Debug, Parser)]
#[command(name = "astmora-pm", about = "Astmora standalone project management external plugin")]
struct Cli {
    #[arg(long, env = "ASTMORA_PM_BIND", default_value = "127.0.0.1:9100")]
    bind: String,

    #[arg(long, env = "ASTMORA_PM_DB", default_value = ".astmora-pm/data.db")]
    db: PathBuf,

    #[arg(long, env = "ASTMORA_PM_PUBLIC_URL")]
    public_url: Option<String>,

    #[arg(long, env = "ASTMORA_PM_TOKEN")]
    token: Option<String>,

    #[arg(long, env = "ASTMORA_SERVER_URL")]
    astmora_url: Option<String>,

    #[arg(long, env = "ASTMORA_PM_EVENT_SECRET")]
    event_secret: Option<String>,

    #[arg(long, env = "ASTMORA_PM_DEFAULT_AGENT", default_value = "agent-lead")]
    default_agent: String,

    /// Populate sample starter project data when the database has no projects yet.
    #[arg(long, env = "ASTMORA_PM_SEED_DEMO", default_value_t = false)]
    seed_demo: bool,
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
    let store = PmStore::open(&cli.db)?;
    if cli.seed_demo {
        store.seed_demo_if_empty()?;
    }

    let config = PmConfig {
        bind: cli.bind.clone(),
        db_path: cli.db,
        public_url: cli.public_url.filter(|s| !s.trim().is_empty()),
        token: cli.token.filter(|s| !s.trim().is_empty()),
        astmora_url: cli.astmora_url.filter(|s| !s.trim().is_empty()),
        event_secret: cli.event_secret.filter(|s| !s.trim().is_empty()),
        default_agent_id: cli.default_agent,
    };

    let state = AppState::new(store, config);
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(&cli.bind).await?;
    tracing::info!("astmora-pm listening on http://{}", cli.bind);
    tracing::info!("manifest: http://{}/.well-known/astmora-plugin.json", cli.bind);
    tracing::info!("web ui:   http://{}/ui", cli.bind);
    tracing::info!("mcp:      http://{}/mcp", cli.bind);

    axum::serve(listener, app).await?;
    Ok(())
}
