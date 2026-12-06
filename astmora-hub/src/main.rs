use std::{net::SocketAddr, path::PathBuf};

use astmora_hub::{
    blob_store::default_blobs_dir_from_db, BlobBackendConfig, HubConfig, HubServer,
    DEFAULT_MAX_FILE_BYTES,
};
use clap::Parser;
use tracing::info;
use url::Url;

#[derive(Debug, Parser)]
#[command(name = "astmora-hub", version, about = "Astmora Hub directory and embedded iroh-relay server")]
struct Args {
    #[arg(long, env = "ASTMORA_HUB_HTTP_BIND", default_value = "127.0.0.1:8787")]
    http_bind: SocketAddr,
    #[arg(long, env = "ASTMORA_HUB_RELAY_BIND", default_value = "127.0.0.1:3340")]
    relay_bind: SocketAddr,
    #[arg(long, env = "ASTMORA_HUB_PUBLIC_URL")]
    public_hub_url: Option<Url>,
    #[arg(long, env = "ASTMORA_HUB_PUBLIC_RELAY_URL")]
    public_relay_url: Option<Url>,
    #[arg(long, env = "ASTMORA_HUB_DB", default_value = "astmora-hub.db")]
    db_path: PathBuf,
    #[arg(long, env = "ASTMORA_HUB_ALLOW_REGISTER", default_value_t = true)]
    allow_register: bool,
    #[arg(long, env = "ASTMORA_HUB_ALLOW_ANONYMOUS_ENROLL", default_value_t = true)]
    allow_anonymous_enroll: bool,
    #[arg(long, env = "ASTMORA_HUB_ACCESS_KEY")]
    access_key: Option<String>,
    #[arg(long, env = "ASTMORA_HUB_ADDR_TTL_SECS", default_value_t = 300)]
    addr_ttl_secs: i64,
    /// Pluggable group file blob storage backend: "local" or "s3" (RustFS / MinIO / OSS / R2 / TOS / AWS S3).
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
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "astmora_hub=info,iroh_relay=warn".into()),
        )
        .init();

    let args = Args::parse();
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
    let server = HubServer::start_with_blob(
        HubConfig {
            http_bind: args.http_bind,
            relay_bind: args.relay_bind,
            public_hub_url: args.public_hub_url,
            public_relay_url: args.public_relay_url,
            db_path: Some(args.db_path),
            allow_register: args.allow_register,
            allow_anonymous_enroll: args.allow_anonymous_enroll,
            access_key: args.access_key,
            addr_ttl_secs: args.addr_ttl_secs,
        },
        blob_config,
        args.max_file_bytes,
    )
    .await?;

    info!(
        http = %server.http_url(),
        relay = %server.relay_url(),
        blob_backend = %backend_label,
        max_file_bytes = args.max_file_bytes,
        "astmora-hub started"
    );

    tokio::signal::ctrl_c().await?;
    info!("shutting down astmora-hub");
    server.shutdown().await;
    Ok(())
}
