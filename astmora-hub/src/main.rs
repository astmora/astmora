use std::{net::SocketAddr, path::PathBuf};

use astmora_hub::{
    blob_store::default_blobs_dir_from_db, BlobBackendConfig, HubConfig, HubRuntimeOptions,
    HubServer, DEFAULT_MAX_FILE_BYTES,
};
use astmora_mesh::proto::{BillingMode, HubEdition};
use clap::Parser;
use tracing::info;
use url::Url;

#[derive(Debug, Parser)]
#[command(
    name = "astmora-hub",
    version,
    about = "Astmora Hub directory, embedded iroh-relay, and native AI model gateway"
)]
struct Args {
    /// Hub HTTP/WebSocket control-plane & AI gateway bind address (default TCP 16880)
    #[arg(long, env = "ASTMORA_HUB_HTTP_BIND", default_value = "0.0.0.0:16880")]
    http_bind: SocketAddr,
    /// Embedded iroh-relay HTTP/WS Upgrade bind address (default TCP 16881)
    #[arg(long, env = "ASTMORA_HUB_RELAY_BIND", default_value = "0.0.0.0:16881")]
    relay_bind: SocketAddr,
    /// Optional explicit UDP bind address for QUIC Address Discovery (QAD).
    #[arg(long, env = "ASTMORA_HUB_RELAY_QUIC_BIND")]
    relay_quic_bind: Option<SocketAddr>,
    /// Disable QUIC Address Discovery (QAD) on the embedded iroh-relay.
    #[arg(long, env = "ASTMORA_HUB_DISABLE_RELAY_QUIC", default_value_t = false)]
    disable_relay_quic: bool,
    #[arg(long, env = "ASTMORA_HUB_PUBLIC_URL")]
    public_hub_url: Option<Url>,
    #[arg(long, env = "ASTMORA_HUB_PUBLIC_RELAY_URL")]
    public_relay_url: Option<Url>,
    /// Base wildcard domain for public Ingress routes (default `astmora.ai`, e.g. `*.astmora.ai`)
    #[arg(long, env = "ASTMORA_HUB_PUBLIC_DOMAIN", default_value = "astmora.ai")]
    public_domain_base: String,
    #[arg(long, env = "ASTMORA_HUB_DB", default_value = "astmora-hub.db")]
    db_path: PathBuf,
    #[arg(long, env = "ASTMORA_HUB_ALLOW_REGISTER", default_value_t = true)]
    allow_register: bool,
    #[arg(long, env = "ASTMORA_HUB_ALLOW_ANONYMOUS_ENROLL", default_value_t = false)]
    allow_anonymous_enroll: bool,
    #[arg(long, env = "ASTMORA_HUB_ACCESS_KEY")]
    access_key: Option<String>,
    /// Separate Hub Admin & Global Edge Relay registration key
    #[arg(long, env = "ASTMORA_HUB_ADMIN_KEY")]
    admin_key: Option<String>,
    #[arg(long, env = "ASTMORA_HUB_ADDR_TTL_SECS", default_value_t = 300)]
    addr_ttl_secs: i64,
    /// Pluggable group file blob storage backend: "local" or "s3"
    #[arg(long, env = "ASTMORA_HUB_BLOB_BACKEND", default_value = "local")]
    blob_backend: String,
    #[arg(long, env = "ASTMORA_HUB_BLOB_DIR")]
    blob_dir: Option<PathBuf>,
    #[arg(long, env = "ASTMORA_HUB_S3_ENDPOINT")]
    s3_endpoint: Option<Url>,
    #[arg(long, env = "ASTMORA_HUB_S3_BUCKET", default_value = "astmora-groups")]
    s3_bucket: String,
    #[arg(long, env = "ASTMORA_HUB_S3_REGION", default_value = "us-east-1")]
    s3_region: String,
    #[arg(long, env = "ASTMORA_HUB_S3_ACCESS_KEY")]
    s3_access_key: Option<String>,
    #[arg(long, env = "ASTMORA_HUB_S3_SECRET_KEY")]
    s3_secret_key: Option<String>,
    #[arg(long, env = "ASTMORA_HUB_S3_PATH_STYLE", default_value_t = true)]
    s3_path_style: bool,
    #[arg(long, env = "ASTMORA_HUB_S3_PREFIX", default_value = "groups")]
    s3_prefix: String,
    #[arg(long, env = "ASTMORA_HUB_MAX_FILE_BYTES", default_value_t = DEFAULT_MAX_FILE_BYTES)]
    max_file_bytes: usize,
    /// Pre-seed one or more Mesh groups with fixed reusable invite codes (`group-name:MG-FIXED-CODE`).
    #[arg(
        long = "bootstrap-group",
        env = "ASTMORA_HUB_BOOTSTRAP_GROUPS",
        value_delimiter = ','
    )]
    bootstrap_groups: Vec<String>,
    /// Product edition: `personal_saas` (default) or `enterprise`.
    #[arg(long, env = "ASTMORA_HUB_EDITION", default_value = "personal_saas")]
    edition: String,
    /// Initial monetization switch: `free_all` (default) or `subscription`.
    #[arg(long, env = "ASTMORA_HUB_BILLING_MODE", default_value = "free_all")]
    billing_mode: String,
    /// Plan tier unlocked for every user while `billing_mode=free_all` (default `max`).
    #[arg(long, env = "ASTMORA_HUB_FREE_ALL_PLAN", default_value = "max")]
    free_all_plan: String,
    /// Allow self-serve plan switching in `subscription` mode without external payment gateway.
    #[arg(long, env = "ASTMORA_HUB_SELF_SERVE_CHECKOUT", default_value_t = false)]
    self_serve_checkout: bool,
    /// Optional legacy standalone `astmora-router` `config.yaml` for one-time auto-import into Hub SQLite.
    #[arg(long, env = "ASTMORA_HUB_ROUTER_CONFIG")]
    router_config: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "astmora_hub=info,iroh_relay=warn".into());
    let use_json_logs = std::env::var("ASTMORA_LOG_FORMAT")
        .ok()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("json"));
    if use_json_logs {
        tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .json()
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .init();
    }

    let args = Args::parse();
    let mut options = HubRuntimeOptions::from_env();
    options.max_file_bytes = args.max_file_bytes;
    if let Some(key) = args.admin_key {
        options.admin_key = Some(key);
    }
    if !args.public_domain_base.trim().is_empty() {
        options.public_domain_base = args
            .public_domain_base
            .trim()
            .trim_matches('.')
            .to_ascii_lowercase();
    }
    if !args.edition.trim().is_empty() {
        options.default_billing.edition = HubEdition::from_str_lossy(&args.edition);
    }
    if !args.billing_mode.trim().is_empty() {
        let mode = BillingMode::from_str_lossy(&args.billing_mode);
        options.default_billing.billing_mode = mode;
        options.default_billing.subscriptions_enabled = mode == BillingMode::Subscription;
    }
    if !args.free_all_plan.trim().is_empty() {
        options.default_billing.free_all_effective_plan_id =
            args.free_all_plan.trim().to_ascii_lowercase();
    }
    if args.self_serve_checkout {
        options.default_billing.self_serve_checkout_enabled = true;
    }
    if args.router_config.is_some() {
        options.legacy_router_config_path = args.router_config;
    }

    let local_dir = args
        .blob_dir
        .clone()
        .unwrap_or_else(|| default_blobs_dir_from_db(Some(&args.db_path)));

    let blob_config = if args.blob_backend.trim().eq_ignore_ascii_case("s3") {
        let endpoint = args.s3_endpoint.clone().ok_or(
            "ASTMORA_HUB_S3_ENDPOINT is required when ASTMORA_HUB_BLOB_BACKEND=s3",
        )?;
        let access_key = args.s3_access_key.clone().ok_or(
            "ASTMORA_HUB_S3_ACCESS_KEY is required when ASTMORA_HUB_BLOB_BACKEND=s3",
        )?;
        let secret_key = args.s3_secret_key.clone().ok_or(
            "ASTMORA_HUB_S3_SECRET_KEY is required when ASTMORA_HUB_BLOB_BACKEND=s3",
        )?;
        BlobBackendConfig::S3 {
            endpoint,
            bucket: args.s3_bucket.clone(),
            region: args.s3_region.clone(),
            access_key,
            secret_key,
            path_style: args.s3_path_style,
            prefix: args.s3_prefix.clone(),
            local_fallback_dir: Some(local_dir),
        }
    } else {
        BlobBackendConfig::Local { dir: local_dir }
    };

    let backend_label = args.blob_backend.clone();
    let server = HubServer::start_with_options(
        HubConfig {
            http_bind: args.http_bind,
            relay_bind: args.relay_bind,
            relay_quic_bind: args.relay_quic_bind,
            disable_relay_quic: args.disable_relay_quic,
            public_hub_url: args.public_hub_url,
            public_relay_url: args.public_relay_url,
            db_path: Some(args.db_path),
            allow_register: args.allow_register,
            allow_anonymous_enroll: args.allow_anonymous_enroll,
            access_key: args.access_key,
            addr_ttl_secs: args.addr_ttl_secs,
        },
        blob_config,
        options,
    )
    .await?;

    for raw_spec in &args.bootstrap_groups {
        let trimmed = raw_spec.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (group_name, fixed_code) = trimmed.split_once(':').ok_or_else(|| {
            format!("invalid --bootstrap-group '{trimmed}', expected format 'group-name:MG-FIXED-CODE'")
        })?;
        let group = server
            .store()
            .ensure_bootstrap_mesh_group(group_name.trim(), fixed_code.trim(), chrono::Utc::now())
            .await?;
        info!(
            group_id = %group.id,
            group_name = %group.name,
            "ensured bootstrap mesh group with fixed invite code"
        );
    }

    info!(
        http = %server.http_url(),
        relay = %server.relay_url(),
        relay_quic = ?server.relay_quic_addr(),
        blob_backend = %backend_label,
        max_file_bytes = args.max_file_bytes,
        "astmora-hub started"
    );

    wait_for_shutdown_signal().await;
    info!("shutting down astmora-hub");
    server.shutdown().await;
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut sig) = term {
                    sig.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
