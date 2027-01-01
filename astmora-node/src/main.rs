use std::path::PathBuf;

use astmora_mesh::{
    proto::{DeviceCapabilitiesDto, RegisterDeviceRequest},
    HubClient, Url, DEFAULT_MAX_XFER_BYTES,
};
use astmora_node::{
    load_node_identity, node_flavor, parse_join_codes, render_systemd_unit, start_node,
    NodeRunConfig,
};
use clap::{Parser, Subcommand};
use tracing::info;

#[cfg(any(feature = "port-forward", feature = "relay", feature = "ingress"))]
use std::net::SocketAddr;
#[cfg(feature = "port-forward")]
use astmora_mesh::EndpointId;
#[cfg(feature = "port-forward")]
use astmora_node::{spawn_local_tcp_forwarder, ExposeRule};

#[cfg(feature = "ingress")]
use astmora_node::NodeIngressConfig;

#[cfg(feature = "relay")]
use astmora_mesh::RelayScope;
#[cfg(feature = "relay")]
use astmora_node::NodeRelayConfig;

#[cfg(feature = "remote-control")]
use astmora_mesh::ControlInviteKind;

#[derive(Debug, Parser)]
#[command(
    name = "astmora-node",
    version,
    about = "Modular lightweight Astmora Mesh node (pure mesh / port-forward / hands / remote-control)"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the long-lived lightweight Mesh node daemon (auto-joins fixed MG-... invite codes on boot)
    Run {
        /// Astmora Hub URL (e.g. https://hub.example.com or http://10.0.0.1:16880)
        #[arg(long, env = "ASTMORA_HUB_URL")]
        hub: Url,
        /// Optional Hub access key (`X-Astmora-Hub-Key`) if the Hub restricts anonymous enrollment
        #[arg(long = "hub-key", env = "ASTMORA_HUB_KEY")]
        hub_key: Option<String>,
        /// Human-friendly device name displayed in Mesh groups (defaults to OS hostname)
        #[arg(long, env = "ASTMORA_NODE_NAME")]
        name: Option<String>,
        /// Directory storing persistent Ed25519 identity (`device.key`) and xfer files
        #[arg(long, env = "ASTMORA_HOME")]
        home: Option<PathBuf>,
        /// Fixed reusable Mesh group invite code(s) to join automatically at startup (`MG-...`).
        /// Repeatable or comma-separated via ASTMORA_JOIN_CODES.
        #[arg(
            long = "join-code",
            env = "ASTMORA_JOIN_CODES",
            value_delimiter = ','
        )]
        join_codes: Vec<String>,
        /// Abort startup if any --join-code fails even when already a member of an existing group
        #[arg(long, env = "ASTMORA_STRICT_JOIN", default_value_t = false)]
        strict_join: bool,
        /// Optional registered Hub account handle (binds device into the account's default group)
        #[arg(long, env = "ASTMORA_ACCOUNT")]
        account: Option<String>,
        /// Optional password for --account
        #[arg(long, env = "ASTMORA_PASSWORD")]
        password: Option<String>,
        /// Register the account first if it does not yet exist
        #[arg(long, default_value_t = false)]
        register: bool,
        /// Custom directory for incoming P2P file transfers (`ALPN_XFER`)
        #[arg(long)]
        xfer_dir: Option<PathBuf>,
        /// Force relay-only QUIC transport (diagnostics / strict firewall testing)
        #[arg(long, default_value_t = false)]
        force_relay_only: bool,
        /// Fixed local UDP port for P2P QUIC direct transport (default 16880; 0 = ephemeral; auto-falls back if busy)
        #[arg(long, env = "ASTMORA_QUIC_PORT", default_value_t = 16880)]
        quic_port: u16,
        /// Enable optional L3 virtual TUN adapter (`10.123.45.0/24`) for direct IP connectivity (requires root / CAP_NET_ADMIN / Administrator)
        #[arg(long, env = "ASTMORA_ENABLE_TUN", default_value_t = false)]
        enable_tun: bool,
        /// Virtual TUN interface name when --enable-tun is set (default `astmora0`)
        #[arg(long, env = "ASTMORA_TUN_NAME", default_value = "astmora0")]
        tun_name: String,
        /// Advertise this node as an internet Exit Node (`ForwardPurpose::Exit`, SSRF-guarded)
        #[arg(long, env = "ASTMORA_ADVERTISE_EXIT", default_value_t = false)]
        advertise_exit: bool,
        /// Advertise LAN/VPC IPv4 CIDR subnet(s) reachable through this node (e.g. `192.168.1.0/24`)
        #[arg(long = "advertise-routes", env = "ASTMORA_ADVERTISE_ROUTES", value_delimiter = ',')]
        advertise_routes: Vec<String>,
        /// Allow trusted Mesh peers to use this node as a LAN/localhost jump host (`ForwardPurpose::Jump`)
        #[arg(long, env = "ASTMORA_ALLOW_JUMP_LAN", default_value_t = false)]
        allow_jump_lan: bool,
        /// Optional globally unique private HubNet domain slug to claim on Hub (e.g. `las-test` -> `las-test.mora` & `*.las-test.mora`)
        #[arg(long = "domain", env = "ASTMORA_MESH_DOMAIN")]
        mesh_domain: Option<String>,
        /// Allow cross-account HubNet peers to initiate inbound L3 `ALPN_TUN` connections to this node's open ports (default `true` for server nodes)
        #[arg(
            long = "hubnet-allow-inbound",
            env = "ASTMORA_HUBNET_ALLOW_INBOUND",
            default_value_t = true,
            action = clap::ArgAction::Set
        )]
        hubnet_allow_inbound: bool,
        /// Optional explicit UDP+TCP bind address for built-in private wildcard DNS server (e.g. `127.0.0.54:53`)
        #[arg(long = "dns-bind", env = "ASTMORA_DNS_BIND")]
        dns_bind: Option<String>,
        /// Expose local TCP service(s) over encrypted P2P `/astmora/fwd/1` to trusted Mesh peers only.
        /// Format: `22`, `127.0.0.1:5432`, or `ssh=127.0.0.1:22`. Default: expose nothing.
        #[cfg(feature = "port-forward")]
        #[arg(long = "expose", env = "ASTMORA_EXPOSE", value_delimiter = ',')]
        expose: Vec<String>,
        /// Enable embedded NAT hole-punching (QAD UDP 16882) + encrypted Relay server (TCP 16881) on this node.
        /// Recommended on Linux servers with a public IP.
        #[cfg(feature = "relay")]
        #[arg(long, env = "ASTMORA_ENABLE_RELAY", default_value_t = false)]
        enable_relay: bool,
        /// TCP bind address for embedded Relay HTTP/WS Upgrade listener (default 0.0.0.0:16881)
        #[cfg(feature = "relay")]
        #[arg(long, env = "ASTMORA_RELAY_BIND", default_value = "0.0.0.0:16881")]
        relay_bind: SocketAddr,
        /// Optional UDP bind address for QAD hole-punching probe (defaults to relay_bind port + 1, i.e. 0.0.0.0:16882)
        #[cfg(feature = "relay")]
        #[arg(long, env = "ASTMORA_RELAY_QUIC_BIND")]
        relay_quic_bind: Option<SocketAddr>,
        /// Disable QAD UDP listener on the embedded Relay server
        #[cfg(feature = "relay")]
        #[arg(long, env = "ASTMORA_DISABLE_RELAY_QUIC", default_value_t = false)]
        disable_relay_quic: bool,
        /// Publicly reachable Relay URL advertised to Mesh peers (e.g. http://<public-ip>:16881 or https://relay.example.com)
        #[cfg(feature = "relay")]
        #[arg(long, env = "ASTMORA_RELAY_PUBLIC_URL")]
        relay_public_url: Option<Url>,
        /// Relay visibility & ACL scope: `group` (default, same account & Mesh group peers only) or `global` (requires --hub-key)
        #[cfg(feature = "relay")]
        #[arg(long, env = "ASTMORA_RELAY_SCOPE", default_value = "group")]
        relay_scope: String,
        /// Optional human-readable region label (e.g. cn-sz, hk, sg)
        #[cfg(feature = "relay")]
        #[arg(long, env = "ASTMORA_RELAY_REGION", default_value = "")]
        relay_region: String,
        /// Enable wildcard public domain HTTPS/WebSocket Edge Ingress (`*.astmora.ai` -> Mesh QUIC)
        #[cfg(feature = "ingress")]
        #[arg(long, env = "ASTMORA_ENABLE_INGRESS", default_value_t = false)]
        enable_ingress: bool,
        /// Wildcard base domain for public Edge Ingress (default `astmora.ai`)
        #[cfg(feature = "ingress")]
        #[arg(long, env = "ASTMORA_INGRESS_DOMAIN", default_value = "astmora.ai")]
        ingress_domain: String,
        /// Public HTTPS bind address for Edge Ingress (default `0.0.0.0:443`)
        #[cfg(feature = "ingress")]
        #[arg(long, env = "ASTMORA_INGRESS_HTTPS_BIND", default_value = "0.0.0.0:443")]
        ingress_https_bind: SocketAddr,
        /// Optional public HTTP bind address for 301 HTTPS redirects (e.g. `0.0.0.0:80`)
        #[cfg(feature = "ingress")]
        #[arg(long, env = "ASTMORA_INGRESS_HTTP_BIND")]
        ingress_http_bind: Option<SocketAddr>,
        /// PEM certificate chain path (`fullchain.pem`) for Edge Ingress (hot-reloaded every 30s)
        #[cfg(feature = "ingress")]
        #[arg(long, env = "ASTMORA_INGRESS_CERT", default_value = "/etc/astmora-ingress/fullchain.pem")]
        ingress_cert: PathBuf,
        /// PEM private key path (`privkey.pem`) for Edge Ingress (hot-reloaded every 30s)
        #[cfg(feature = "ingress")]
        #[arg(long, env = "ASTMORA_INGRESS_KEY", default_value = "/etc/astmora-ingress/privkey.pem")]
        ingress_key: PathBuf,
        /// Optional static website directory served for apex (`<domain>`) and `www.<domain>`
        #[cfg(feature = "ingress")]
        #[arg(long, env = "ASTMORA_INGRESS_SITE_DIR")]
        ingress_site_dir: Option<PathBuf>,
        /// Optional local webroot for HTTP-01 `/.well-known/acme-challenge/*` on port 80
        #[cfg(feature = "ingress")]
        #[arg(long, env = "ASTMORA_INGRESS_ACME_WEBROOT")]
        ingress_acme_webroot: Option<PathBuf>,
        /// Optional primary edge node `host:port` to proxy HTTP-01 ACME challenges to
        #[cfg(feature = "ingress")]
        #[arg(long, env = "ASTMORA_INGRESS_ACME_PROXY")]
        ingress_acme_proxy: Option<String>,
        /// Disable the compiled-in Hands/ACP handler at runtime
        #[cfg(feature = "hands")]
        #[arg(long, default_value_t = false)]
        no_hands: bool,
        /// Workspace root directory for Hands execution (defaults to current working directory)
        #[cfg(feature = "hands")]
        #[arg(long, env = "ASTMORA_WORKSPACE")]
        workspace: Option<PathBuf>,
        /// Allow Hands tools to access full filesystem beyond --workspace
        #[cfg(feature = "hands")]
        #[arg(long, env = "ASTMORA_FULL_DISK", default_value_t = false)]
        full_disk: bool,
        /// Restrict Hands tools to read-only operations (blocks write/edit/bash)
        #[cfg(feature = "hands")]
        #[arg(long, env = "ASTMORA_READ_ONLY", default_value_t = false)]
        read_only: bool,
        /// Disable the compiled-in Remote Control host handler at runtime
        #[cfg(feature = "remote-control")]
        #[arg(long, default_value_t = false)]
        no_control: bool,
        /// Generate & print a fresh one-time remote control invite code (`RC1-...`) at startup
        #[cfg(feature = "remote-control")]
        #[arg(long, default_value_t = false)]
        init_one_time_code: bool,
        /// Generate & print a fresh permanent remote control invite code (`RCP-...`) at startup
        #[cfg(feature = "remote-control")]
        #[arg(long, default_value_t = false)]
        init_permanent_code: bool,
    },

    /// One-shot enroll this device and join one or more Mesh groups using fixed MG-... invite codes
    Join {
        #[arg(long, env = "ASTMORA_HUB_URL")]
        hub: Url,
        #[arg(long = "hub-key", env = "ASTMORA_HUB_KEY")]
        hub_key: Option<String>,
        #[arg(long, env = "ASTMORA_NODE_NAME")]
        name: Option<String>,
        #[arg(long, env = "ASTMORA_HOME")]
        home: Option<PathBuf>,
        #[arg(
            long = "join-code",
            env = "ASTMORA_JOIN_CODES",
            value_delimiter = ',',
            required = true
        )]
        join_codes: Vec<String>,
    },

    /// Inspect local node identity, joined Mesh groups, and discovered online peers
    Status {
        #[arg(long, env = "ASTMORA_HUB_URL")]
        hub: Url,
        #[arg(long = "hub-key", env = "ASTMORA_HUB_KEY")]
        hub_key: Option<String>,
        #[arg(long, env = "ASTMORA_HOME")]
        home: Option<PathBuf>,
    },

    /// Forward a local TCP port over encrypted P2P `/astmora/fwd/1` to an exposed port on a Mesh peer
    #[cfg(feature = "port-forward")]
    Forward {
        #[arg(long, env = "ASTMORA_HUB_URL")]
        hub: Url,
        #[arg(long = "hub-key", env = "ASTMORA_HUB_KEY")]
        hub_key: Option<String>,
        #[arg(long, env = "ASTMORA_HOME")]
        home: Option<PathBuf>,
        /// Target peer node_id or device name in a shared Mesh group
        #[arg(long)]
        peer: String,
        /// Local bind address (e.g. 127.0.0.1:2222)
        #[arg(long, default_value = "127.0.0.1:0")]
        listen: SocketAddr,
        /// Target port or alias exposed by the remote server (e.g. `22`, `ssh`, `127.0.0.1:5432`)
        #[arg(long)]
        target: String,
    },

    /// View, refresh, or toggle standalone remote control invite codes (one-time & permanent)
    #[cfg(feature = "remote-control")]
    ControlCodes {
        #[arg(long, env = "ASTMORA_HUB_URL")]
        hub: Url,
        #[arg(long = "hub-key", env = "ASTMORA_HUB_KEY")]
        hub_key: Option<String>,
        #[arg(long, env = "ASTMORA_HOME")]
        home: Option<PathBuf>,
        /// Manually refresh the one-time invite code (`RC1-...`)
        #[arg(long, default_value_t = false)]
        refresh_one_time: bool,
        /// Manually refresh the permanent invite code (`RCP-...`) and revoke active permanent sessions
        #[arg(long, default_value_t = false)]
        refresh_permanent: bool,
        /// Enable or disable the permanent invite code (`true`/`false`)
        #[arg(long)]
        permanent_enabled: Option<bool>,
    },

    /// Print a ready-to-install Linux systemd service unit for this node
    SystemdUnit {
        #[arg(long, default_value = "/usr/local/bin/astmora-node")]
        bin_path: String,
        #[arg(long, env = "ASTMORA_HUB_URL")]
        hub: Url,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "/var/lib/astmora-node")]
        home: String,
        #[arg(long = "join-code", value_delimiter = ',')]
        join_codes: Vec<String>,
        #[arg(long = "hub-key")]
        hub_key: Option<String>,
        #[arg(long = "expose", value_delimiter = ',')]
        expose: Vec<String>,
        /// Fixed UDP QUIC port (default 16880; 0 = ephemeral)
        #[arg(long, default_value_t = 16880)]
        quic_port: u16,
        /// Emit --enable-tun flag in the generated systemd unit
        #[arg(long, default_value_t = false)]
        enable_tun: bool,
        /// Emit --enable-relay flags (fixed TCP 16881 Relay + UDP 16882 QAD) in the generated unit
        #[arg(long, default_value_t = false)]
        enable_relay: bool,
        #[arg(long)]
        relay_public_url: Option<Url>,
        #[arg(long, default_value = "group")]
        relay_scope: String,
        #[arg(long, default_value = "")]
        relay_region: String,
        /// Emit --advertise-exit in the generated systemd unit
        #[arg(long, default_value_t = false)]
        advertise_exit: bool,
        /// Emit --advertise-routes CIDR(s) in the generated systemd unit
        #[arg(long = "advertise-routes", value_delimiter = ',')]
        advertise_routes: Vec<String>,
        /// Emit --allow-jump-lan in the generated systemd unit
        #[arg(long, default_value_t = false)]
        allow_jump_lan: bool,
        /// Optional private HubNet domain slug to claim (`--domain`) in the generated systemd unit
        #[arg(long = "domain")]
        mesh_domain: Option<String>,
    },
}

fn resolve_worker_threads() -> usize {
    if let Ok(raw) = std::env::var("ASTMORA_WORKER_THREADS") {
        if let Ok(n) = raw.trim().parse::<usize>() {
            if n >= 1 {
                return n.min(64);
            }
        }
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(2, 4)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let workers = resolve_worker_threads();
    let rt = if workers == 1 {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
    } else {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers)
            .enable_all()
            .build()?
    };
    rt.block_on(async_main())
}

async fn async_main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "remote-control")]
    {
        if let Some(res) = astmora_control::maybe_run_vdd_maintenance_from_env() {
            if let Err(err) = res {
                eprintln!("[vdd-maintenance] {err}");
                std::process::exit(1);
            }
            return Ok(());
        }
        if let Some(res) = astmora_control::maybe_run_display_watchdog_from_env() {
            if let Err(err) = res {
                eprintln!("[display-watchdog] {err}");
                std::process::exit(1);
            }
            return Ok(());
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "astmora_node=info,astmora_mesh=info,iroh=warn".into()),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Run {
            hub,
            hub_key,
            name,
            home,
            join_codes,
            strict_join,
            account,
            password,
            register,
            xfer_dir,
            force_relay_only,
            quic_port,
            enable_tun,
            tun_name,
            advertise_exit,
            advertise_routes,
            allow_jump_lan,
            mesh_domain,
            hubnet_allow_inbound,
            dns_bind,
            #[cfg(feature = "port-forward")]
            expose,
            #[cfg(feature = "relay")]
            enable_relay,
            #[cfg(feature = "relay")]
            relay_bind,
            #[cfg(feature = "relay")]
            relay_quic_bind,
            #[cfg(feature = "relay")]
            disable_relay_quic,
            #[cfg(feature = "relay")]
            relay_public_url,
            #[cfg(feature = "relay")]
            relay_scope,
            #[cfg(feature = "relay")]
            relay_region,
            #[cfg(feature = "ingress")]
            enable_ingress,
            #[cfg(feature = "ingress")]
            ingress_domain,
            #[cfg(feature = "ingress")]
            ingress_https_bind,
            #[cfg(feature = "ingress")]
            ingress_http_bind,
            #[cfg(feature = "ingress")]
            ingress_cert,
            #[cfg(feature = "ingress")]
            ingress_key,
            #[cfg(feature = "ingress")]
            ingress_site_dir,
            #[cfg(feature = "ingress")]
            ingress_acme_webroot,
            #[cfg(feature = "ingress")]
            ingress_acme_proxy,
            #[cfg(feature = "hands")]
            no_hands,
            #[cfg(feature = "hands")]
            workspace,
            #[cfg(feature = "hands")]
            full_disk,
            #[cfg(feature = "hands")]
            read_only,
            #[cfg(feature = "remote-control")]
            no_control,
            #[cfg(feature = "remote-control")]
            init_one_time_code,
            #[cfg(feature = "remote-control")]
            init_permanent_code,
        } => {
            #[cfg(feature = "port-forward")]
            let parsed_expose: Vec<ExposeRule> = expose
                .iter()
                .filter(|s| !s.trim().is_empty())
                .map(|s| ExposeRule::parse(s))
                .collect::<Result<Vec<_>, _>>()?;

            let cfg = NodeRunConfig {
                hub_url: hub,
                hub_key,
                name,
                home,
                join_codes,
                strict_join,
                account,
                password,
                register_account: register,
                xfer_dir,
                max_xfer_bytes: DEFAULT_MAX_XFER_BYTES,
                force_relay_only,
                quic_port: if quic_port == 0 { None } else { Some(quic_port) },
                relay_url: None,
                enable_tun,
                tun_name: Some(tun_name),
                advertise_exit,
                advertise_routes,
                allow_jump_lan,
                mesh_domain,
                hubnet_allow_inbound,
                dns_bind,
                #[cfg(feature = "port-forward")]
                expose: parsed_expose,
                #[cfg(feature = "ingress")]
                ingress: if enable_ingress {
                    Some(NodeIngressConfig {
                        domain_base: ingress_domain,
                        https_bind: ingress_https_bind,
                        http_bind: ingress_http_bind,
                        cert_path: ingress_cert,
                        key_path: ingress_key,
                        site_dir: ingress_site_dir,
                        acme_webroot: ingress_acme_webroot,
                        acme_proxy_upstream: ingress_acme_proxy,
                    })
                } else {
                    None
                },
                #[cfg(feature = "relay")]
                relay: if enable_relay {
                    Some(NodeRelayConfig {
                        bind_addr: relay_bind,
                        public_url: relay_public_url,
                        quic_bind_addr: relay_quic_bind,
                        disable_quic: disable_relay_quic,
                        scope: RelayScope::from_str_lossy(&relay_scope),
                        region: relay_region,
                    })
                } else {
                    None
                },
                #[cfg(feature = "hands")]
                enable_hands: !no_hands,
                #[cfg(feature = "hands")]
                workspace,
                #[cfg(feature = "hands")]
                full_disk,
                #[cfg(feature = "hands")]
                read_only,
                #[cfg(feature = "remote-control")]
                enable_control: !no_control,
                #[cfg(feature = "remote-control")]
                init_one_time_code,
                #[cfg(feature = "remote-control")]
                init_permanent_code,
            };

            let running = start_node(cfg).await?;
            info!(
                flavor = node_flavor(),
                node_id = %running.node_id_str(),
                name = %running.identity.name,
                mesh_ip = ?running.mesh_ip,
                groups = running.joined_groups.len(),
                "astmora-node online"
            );
            if let Some(ref ip) = running.mesh_ip {
                println!("  [Mesh IP] {ip} (10.123.45.0/24)");
            }
            if let Some(ref dom) = running.mesh_domain {
                println!(
                    "  [Domain]  {dom}.{} & *.{dom}.{} (personal: {dom}.astmora)",
                    running.hubnet.domain_suffix, running.hubnet.domain_suffix
                );
            }
            if running.hubnet.enabled {
                println!(
                    "  [HubNet]  enabled (suffix=.{}, inbound={})",
                    running.hubnet.domain_suffix, running.hubnet_allow_inbound
                );
            }
            if let Some(ref tun) = running.tun {
                println!(
                    "  [TUN]     {} ({}/{})",
                    tun.interface_name(),
                    tun.self_ip(),
                    astmora_mesh::ASTMORA_MESH_TUN_PREFIX_LEN
                );
            }
            if running.advertise_exit {
                println!("  [Exit Node]     enabled (SSRF-guarded internet egress)");
            }
            if !running.advertise_routes.is_empty() {
                println!("  [Subnet Routes] {}", running.advertise_routes.join(", "));
            }
            if running.allow_jump_lan {
                println!("  [Jump Forward]  enabled (trusted Mesh peers only)");
            }
            for g in &running.joined_groups {
                println!(
                    "  [Mesh Group] {} ({}) — {} members ({} online)",
                    g.name, g.id, g.member_count, g.online_count
                );
            }
            #[cfg(feature = "ingress")]
            {
                if let Some(ref ingress) = running.ingress {
                    println!(
                        "  [Edge Ingress]  *.{} (https={}, http_redirect={:?})",
                        ingress.domain_base(),
                        ingress.https_addr(),
                        ingress.http_addr()
                    );
                }
            }
            #[cfg(feature = "relay")]
            {
                if let Some(ref relay) = running.relay {
                    println!(
                        "  [Embedded Relay] {} (bind={}, qad={:?}, scope={})",
                        relay.public_url(),
                        relay.bound_addr(),
                        relay.quic_addr(),
                        relay.scope().as_str()
                    );
                }
            }
            #[cfg(feature = "remote-control")]
            {
                if let Some(ref code) = running.initial_one_time_code {
                    println!("  [Remote Control One-Time Code]  {code} (auto-rotates after use)");
                }
                if let Some(ref code) = running.initial_permanent_code {
                    println!("  [Remote Control Permanent Code] {code} (manual refresh only)");
                }
            }

            tokio::signal::ctrl_c().await?;
            info!("shutting down astmora-node");
            running.shutdown().await;
        }

        Commands::Join {
            hub,
            hub_key,
            name,
            home,
            join_codes,
        } => {
            let (resolved_home, identity) = load_node_identity(home.as_deref(), name.as_deref())?;
            let client = HubClient::new(hub, identity.secret_key.clone())?;
            client.set_access_key(hub_key);
            let mut caps = DeviceCapabilitiesDto::default();
            caps.extra
                .insert("node_flavor".to_owned(), serde_json::json!(node_flavor()));
            client
                .enroll_device(&RegisterDeviceRequest {
                    name: identity.name.clone(),
                    legacy_device_id: identity.legacy_device_id.clone(),
                    machine_id: astmora_mesh::compute_machine_id(&resolved_home),
                    os: std::env::consts::OS.to_owned(),
                    arch: std::env::consts::ARCH.to_owned(),
                    app_version: format!("astmora-node/{}", env!("CARGO_PKG_VERSION")),
                    capabilities: caps,
                })
                .await?;
            for code in parse_join_codes(&join_codes) {
                let grp = client.join_mesh_group(&code).await?;
                println!(
                    "Joined Mesh group '{}' ({}) — {} members",
                    grp.name, grp.id, grp.member_count
                );
            }
        }

        Commands::Status { hub, hub_key, home } => {
            let (_, identity) = load_node_identity(home.as_deref(), None)?;
            let client = HubClient::new(hub, identity.secret_key.clone())?;
            client.set_access_key(hub_key);
            println!("Flavor:  {}", node_flavor());
            println!("Name:    {}", identity.name);
            println!("Node ID: {}", identity.node_id_str());
            match client.list_mesh_groups().await {
                Ok(groups) => {
                    println!("\nMesh Groups ({}):", groups.groups.len());
                    for g in groups.groups {
                        println!(
                            "  - {} ({}) [{} members, {} online]",
                            g.name, g.id, g.member_count, g.online_count
                        );
                    }
                }
                Err(err) => println!("\nMesh Groups: unavailable ({err})"),
            }
            match client.list_nodes().await {
                Ok(nodes) => {
                    if let Some(me) = nodes.nodes.iter().find(|n| n.node_id == identity.node_id_str()) {
                        if let Some(ref ip) = me.mesh_ip {
                            println!("Mesh IP: {ip}");
                        }
                    }
                    println!("\nDiscovered Peers ({}):", nodes.nodes.len());
                    for n in nodes.nodes {
                        let addrs: Vec<String> = n.direct_addrs.iter().map(|a| a.ip().to_string()).collect();
                        println!(
                            "  - {} [{}] mesh_ip={} online={} relation={:?} os={}/{} addrs={:?}",
                            n.name,
                            n.node_id,
                            n.mesh_ip.as_deref().unwrap_or("-"),
                            n.online,
                            n.relation,
                            n.os,
                            n.arch,
                            addrs,
                        );
                    }
                }
                Err(err) => println!("\nDiscovered Peers: unavailable ({err})"),
            }
            match client.list_relays().await {
                Ok(relays) => {
                    println!("\nAvailable Relays ({}):", relays.relays.len());
                    for r in relays.relays {
                        println!(
                            "  - {} ({}) url={} qad={:?} scope={} region={}",
                            r.name,
                            r.node_id,
                            r.relay_url,
                            r.quic_port,
                            r.scope.as_str(),
                            r.region
                        );
                    }
                }
                Err(err) => println!("\nAvailable Relays: unavailable ({err})"),
            }
        }

        #[cfg(feature = "port-forward")]
        Commands::Forward {
            hub,
            hub_key,
            home,
            peer,
            listen,
            target,
        } => {
            let mut cfg = NodeRunConfig::minimal(hub);
            cfg.hub_key = hub_key;
            cfg.home = home;
            #[cfg(feature = "hands")]
            {
                cfg.enable_hands = false;
            }
            #[cfg(feature = "remote-control")]
            {
                cfg.enable_control = false;
            }
            let running = start_node(cfg).await?;
            let peer_ep = resolve_peer_endpoint(&running, &peer).await?;
            let (bound, handle) = spawn_local_tcp_forwarder(
                running.mesh_node().clone(),
                peer_ep,
                listen,
                target.clone(),
            )
            .await?;
            println!("Forwarding local TCP {bound} -> peer {peer_ep} target '{target}' (Ctrl+C to stop)");
            tokio::signal::ctrl_c().await?;
            handle.abort();
            running.shutdown().await;
        }

        #[cfg(feature = "remote-control")]
        Commands::ControlCodes {
            hub,
            hub_key,
            home,
            refresh_one_time,
            refresh_permanent,
            permanent_enabled,
        } => {
            let (_, identity) = load_node_identity(home.as_deref(), None)?;
            let client = HubClient::new(hub, identity.secret_key.clone())?;
            client.set_access_key(hub_key);

            if let Some(enabled) = permanent_enabled {
                client
                    .set_control_invite_enabled(ControlInviteKind::Permanent, enabled)
                    .await?;
            }
            if refresh_one_time {
                let v = client
                    .refresh_control_invite(ControlInviteKind::OneTime)
                    .await?;
                println!(
                    "Refreshed One-Time Code (v{}): {}",
                    v.version,
                    v.code.unwrap_or_default()
                );
            }
            if refresh_permanent {
                let v = client
                    .refresh_control_invite(ControlInviteKind::Permanent)
                    .await?;
                println!(
                    "Refreshed Permanent Code (v{}): {}",
                    v.version,
                    v.code.unwrap_or_default()
                );
            }
            let invites = client.get_control_invites().await?;
            let ot_plain = invites.one_time.as_ref().and_then(|v| {
                astmora_node::control_host::unseal_control_code(
                    &identity.secret_key,
                    ControlInviteKind::OneTime,
                    v.code_sealed.as_deref(),
                )
            });
            let perm_plain = invites.permanent.as_ref().and_then(|v| {
                astmora_node::control_host::unseal_control_code(
                    &identity.secret_key,
                    ControlInviteKind::Permanent,
                    v.code_sealed.as_deref(),
                )
            });
            println!(
                "One-Time Code:  {} (v{}, auto-rotates after use)",
                ot_plain.as_deref().unwrap_or("<not generated; run --refresh-one-time>"),
                invites.one_time.as_ref().map(|v| v.version).unwrap_or(0)
            );
            println!(
                "Permanent Code: {} (v{}, enabled={})",
                perm_plain.as_deref().unwrap_or("<not generated; run --refresh-permanent>"),
                invites.permanent.as_ref().map(|v| v.version).unwrap_or(0),
                invites.permanent.as_ref().map(|v| v.enabled).unwrap_or(false)
            );
        }

        Commands::SystemdUnit {
            bin_path,
            hub,
            name,
            home,
            join_codes,
            hub_key,
            expose,
            quic_port,
            enable_tun,
            enable_relay,
            relay_public_url,
            relay_scope,
            relay_region,
            advertise_exit,
            advertise_routes,
            allow_jump_lan,
            mesh_domain,
        } => {
            let codes = parse_join_codes(&join_codes);
            let mut extra_args = vec!["--quic-port".to_owned(), quic_port.to_string()];
            if let Some(dom) = mesh_domain.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                extra_args.push("--domain".to_owned());
                extra_args.push(dom.to_owned());
            }
            if enable_tun {
                extra_args.push("--enable-tun".to_owned());
            }
            if advertise_exit {
                extra_args.push("--advertise-exit".to_owned());
            }
            for route in advertise_routes.into_iter().filter(|s| !s.trim().is_empty()) {
                extra_args.push("--advertise-routes".to_owned());
                extra_args.push(route.trim().to_owned());
            }
            if allow_jump_lan {
                extra_args.push("--allow-jump-lan".to_owned());
            }
            if enable_relay {
                extra_args.push("--enable-relay".to_owned());
                extra_args.push("--relay-bind".to_owned());
                extra_args.push("0.0.0.0:16881".to_owned());
                extra_args.push("--relay-scope".to_owned());
                extra_args.push(relay_scope);
                if let Some(pub_url) = relay_public_url {
                    extra_args.push("--relay-public-url".to_owned());
                    extra_args.push(pub_url.as_str().trim_end_matches('/').to_owned());
                }
                if !relay_region.trim().is_empty() {
                    extra_args.push("--relay-region".to_owned());
                    extra_args.push(relay_region.trim().to_owned());
                }
            }
            let unit = render_systemd_unit(
                &bin_path,
                hub.as_str().trim_end_matches('/'),
                name.as_deref(),
                &home,
                &codes,
                hub_key.as_deref(),
                &expose,
                &extra_args,
            );
            print!("{unit}");
        }
    }

    Ok(())
}

#[cfg(feature = "port-forward")]
async fn resolve_peer_endpoint(
    running: &astmora_node::RunningNode,
    peer_arg: &str,
) -> Result<EndpointId, String> {
    let trimmed = peer_arg.trim();
    if let Ok(ep) = trimmed.parse::<EndpointId>() {
        return Ok(ep);
    }
    let nodes = running
        .hub_client()
        .list_nodes()
        .await
        .map_err(|e| format!("list peers from Hub failed: {e}"))?;
    let found = nodes
        .nodes
        .into_iter()
        .find(|n| n.name.eq_ignore_ascii_case(trimmed) || n.node_id == trimmed)
        .ok_or_else(|| format!("peer '{trimmed}' not found in your Mesh groups"))?;
    found
        .node_id
        .parse::<EndpointId>()
        .map_err(|e| format!("invalid peer endpoint id: {e}"))
}
