//! `astmora-node`: Modular lightweight Astmora Mesh node binary & library.
//!
//! Built with Cargo feature flags so operators can ship distinct slim binaries:
//! - `--no-default-features`: Minimal Pure Mesh node (`ALPN_PING` + `ALPN_XFER` only)
//! - `default` (`port-forward`): Pure Mesh + explicit opt-in encrypted TCP port forwarding (`ALPN_FWD`)
//! - `hands`: Lightweight Server Hands + Remote ACP execution (`ALPN_WORKBENCH`) with zero `astmora-core`/SQLite/Web UI
//! - `remote-control`: Lightweight Remote Control host (`ALPN_CONTROL`) with dual one-time/permanent invite codes
//! - `full`: All modular node features combined

pub mod bell;
#[cfg(feature = "remote-control")]
pub mod control_host;
#[cfg(feature = "port-forward")]
pub mod forward;
#[cfg(feature = "hands")]
pub mod hands_host;
#[cfg(feature = "ingress")]
pub mod ingress_host;
#[cfg(feature = "relay")]
pub mod relay_host;

use std::{
    collections::HashSet,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use astmora_mesh::{
    compute_machine_id,
    identity::{
        device_key_path, load_or_create_with_legacy, resolve_astmora_home, save_device_keypair,
    },
    parse_advertise_subnets,
    proto::{
        DeviceCapabilitiesDto, MeshGroupView, PatchDeviceRequest, PeerRelation,
        RegisterDeviceRequest,
    },
    DeviceKeypair, EndpointId, ExitProxyRouter, ForwardServerPolicy, HubClient, HubNetConfig,
    MeshDnsResolver, MeshDnsServer, MeshNode, MeshNodeConfig, MeshTunHandle, MeshTunRouter,
    TrafficCounters, Url, ASTMORA_MESH_DEFAULT_TUN_NAME, DEFAULT_MAX_XFER_BYTES,
};
use serde_json::json;
use tokio::{sync::watch, task::JoinHandle};
use tracing::{debug, info, warn};

#[cfg(feature = "remote-control")]
use astmora_mesh::ControlInviteKind;

#[cfg(feature = "port-forward")]
pub use forward::{dial_forwarded_stream, spawn_local_tcp_forwarder, ExposeRule};

#[cfg(feature = "remote-control")]
pub use control_host::StandaloneNodeControlState;

#[cfg(feature = "ingress")]
pub use ingress_host::{
    extract_ingress_slug, start_node_ingress, NodeIngressConfig, RunningNodeIngress,
};

#[cfg(feature = "relay")]
pub use relay_host::{NodeRelayConfig, RunningNodeRelay};

/// Compile-time flavor identifier reported in node capabilities & CLI output.
pub fn node_flavor() -> &'static str {
    let fwd = cfg!(feature = "port-forward");
    let relay = cfg!(feature = "relay");
    let hands = cfg!(feature = "hands");
    let rc = cfg!(feature = "remote-control");
    match (fwd, relay, hands, rc) {
        (true, true, true, true) => "mesh-full",
        (false, false, false, false) => "mesh-only",
        (true, false, false, false) => "mesh-port-forward",
        (false, true, false, false) => "mesh-relay",
        (true, true, false, false) => "mesh-relay-fwd",
        (false, false, true, false) => "mesh-hands",
        (true, false, true, false) => "mesh-hands-fwd",
        (false, false, false, true) => "mesh-remote",
        (true, false, false, true) => "mesh-remote-fwd",
        _ => "mesh-custom",
    }
}

/// Normalizes repeatable / comma-separated fixed invite codes (`MG-...`).
pub fn parse_join_codes(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw {
        for part in item.split([',', ';', '\n', '\r']) {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = trimmed.to_ascii_uppercase();
            if seen.insert(normalized.clone()) {
                out.push(normalized);
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct NodeRunConfig {
    pub hub_url: Url,
    pub hub_key: Option<String>,
    pub name: Option<String>,
    pub home: Option<PathBuf>,
    pub join_codes: Vec<String>,
    /// If true, abort startup if ANY `--join-code` fails (even if already a member of another group).
    /// If false (default), tolerate a stale/rotated code when the node already belongs to >=1 group.
    pub strict_join: bool,
    pub account: Option<String>,
    pub password: Option<String>,
    pub register_account: bool,
    pub xfer_dir: Option<PathBuf>,
    pub max_xfer_bytes: u64,
    pub force_relay_only: bool,
    /// Optional fixed local UDP port for direct P2P QUIC transport (e.g. `16880` on a server).
    pub quic_port: Option<u16>,
    /// Optional explicit Relay URL override (disables automatic multi-relay sync when set).
    pub relay_url: Option<Url>,
    /// Optional L3 virtual TUN adapter (`10.123.45.0/24`, default `false` — requires root / CAP_NET_ADMIN / Administrator).
    pub enable_tun: bool,
    /// Optional TUN interface name when `enable_tun` is true (defaults to `"astmora0"`).
    pub tun_name: Option<String>,
    /// Advertise this node as an internet Exit Node (`ForwardPurpose::Exit`, SSRF-guarded).
    pub advertise_exit: bool,
    /// Advertise LAN/VPC IPv4 CIDRs (e.g. `192.168.1.0/24`) reachable through this node as an SD-WAN Subnet Router.
    pub advertise_routes: Vec<String>,
    /// Allow trusted Mesh peers to use this node as an arbitrary TCP/SOCKS5 LAN jump host (`ForwardPurpose::Jump`).
    pub allow_jump_lan: bool,
    /// Optional globally unique private HubNet domain slug to claim on startup (e.g. `"las-test"` ->
    /// `las-test.mora` & `*.las-test.mora`).
    pub mesh_domain: Option<String>,
    /// Allow cross-account HubNet peers to initiate inbound L3 `ALPN_TUN` connections to this
    /// node's open ports when HubNet is enabled on the Hub (defaults to `true` for server nodes).
    pub hubnet_allow_inbound: bool,
    /// Optional explicit bind address for the built-in private wildcard DNS server (e.g. `127.0.0.54:53`).
    pub dns_bind: Option<String>,
    #[cfg(feature = "port-forward")]
    pub expose: Vec<ExposeRule>,
    #[cfg(feature = "ingress")]
    pub ingress: Option<NodeIngressConfig>,
    #[cfg(feature = "relay")]
    pub relay: Option<NodeRelayConfig>,
    #[cfg(feature = "hands")]
    pub enable_hands: bool,
    #[cfg(feature = "hands")]
    pub workspace: Option<PathBuf>,
    #[cfg(feature = "hands")]
    pub full_disk: bool,
    #[cfg(feature = "hands")]
    pub read_only: bool,
    #[cfg(feature = "remote-control")]
    pub enable_control: bool,
    #[cfg(feature = "remote-control")]
    pub init_one_time_code: bool,
    #[cfg(feature = "remote-control")]
    pub init_permanent_code: bool,
}

impl NodeRunConfig {
    pub fn minimal(hub_url: Url) -> Self {
        Self {
            hub_url,
            hub_key: None,
            name: None,
            home: None,
            join_codes: Vec::new(),
            strict_join: false,
            account: None,
            password: None,
            register_account: false,
            xfer_dir: None,
            max_xfer_bytes: DEFAULT_MAX_XFER_BYTES,
            force_relay_only: false,
            quic_port: None,
            relay_url: None,
            enable_tun: false,
            tun_name: None,
            advertise_exit: false,
            advertise_routes: Vec::new(),
            allow_jump_lan: false,
            mesh_domain: None,
            hubnet_allow_inbound: true,
            dns_bind: None,
            #[cfg(feature = "port-forward")]
            expose: Vec::new(),
            #[cfg(feature = "ingress")]
            ingress: None,
            #[cfg(feature = "relay")]
            relay: None,
            #[cfg(feature = "hands")]
            enable_hands: true,
            #[cfg(feature = "hands")]
            workspace: None,
            #[cfg(feature = "hands")]
            full_disk: false,
            #[cfg(feature = "hands")]
            read_only: false,
            #[cfg(feature = "remote-control")]
            enable_control: true,
            #[cfg(feature = "remote-control")]
            init_one_time_code: false,
            #[cfg(feature = "remote-control")]
            init_permanent_code: false,
        }
    }
}

pub struct RunningNode {
    pub identity: DeviceKeypair,
    pub home: PathBuf,
    pub mesh_ip: Option<String>,
    pub mesh_domain: Option<String>,
    pub hubnet: HubNetConfig,
    pub hubnet_allow_inbound: bool,
    pub node: Arc<MeshNode>,
    pub tun: Option<Arc<MeshTunHandle>>,
    pub dns_server: Option<MeshDnsServer>,
    pub inbound_forward_counters: Arc<TrafficCounters>,
    pub advertise_exit: bool,
    pub advertise_routes: Vec<String>,
    pub allow_jump_lan: bool,
    pub joined_groups: Vec<MeshGroupView>,
    #[cfg(feature = "ingress")]
    pub ingress: Option<RunningNodeIngress>,
    #[cfg(feature = "relay")]
    pub relay: Option<RunningNodeRelay>,
    #[cfg(feature = "remote-control")]
    pub control_state: Option<Arc<StandaloneNodeControlState>>,
    #[cfg(feature = "remote-control")]
    pub initial_one_time_code: Option<String>,
    #[cfg(feature = "remote-control")]
    pub initial_permanent_code: Option<String>,
    shutdown_tx: watch::Sender<bool>,
    bell_task: JoinHandle<()>,
}

impl RunningNode {
    pub fn node_id(&self) -> EndpointId {
        self.identity.node_id()
    }

    pub fn node_id_str(&self) -> String {
        self.identity.node_id_str()
    }

    pub fn hub_client(&self) -> &Arc<HubClient> {
        self.node.hub_client()
    }

    pub fn mesh_node(&self) -> &Arc<MeshNode> {
        &self.node
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        self.bell_task.abort();
        let _ = self.bell_task.await;
        if let Some(dns) = self.dns_server {
            dns.shutdown().await;
        }
        if let Some(tun) = self.tun {
            tun.shutdown().await;
        }
        #[cfg(feature = "ingress")]
        if let Some(ingress) = self.ingress {
            ingress.shutdown().await;
        }
        #[cfg(feature = "relay")]
        if let Some(relay) = self.relay {
            relay.shutdown().await;
        }
        match Arc::try_unwrap(self.node) {
            Ok(owned) => owned.shutdown().await,
            Err(shared) => {
                // Fallback if external tasks still hold an Arc<MeshNode> clone:
                // still close the underlying QUIC endpoint with a bounded timeout so
                // sockets and relay connections tear down cleanly.
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    shared.raw_endpoint().close(),
                )
                .await;
            }
        }
    }
}

pub fn load_node_identity(
    explicit_home: Option<&Path>,
    explicit_name: Option<&str>,
) -> Result<(PathBuf, DeviceKeypair), String> {
    let home = resolve_astmora_home(explicit_home);
    let mut kp = load_or_create_with_legacy(&home, None)
        .map_err(|e| format!("load/create device identity in {}: {e}", home.display()))?;
    if let Some(raw_name) = explicit_name.map(str::trim).filter(|s| !s.is_empty()) {
        let clean: String = raw_name.chars().take(64).collect();
        if kp.name != clean {
            kp.name = clean;
            save_device_keypair(&device_key_path(&home), &kp)
                .map_err(|e| format!("save updated device name: {e}"))?;
        }
    }
    Ok((home, kp))
}

/// Enrolls/authenticates this device with the Hub, joins any configured fixed invite codes,
/// and starts the P2P QUIC endpoint + real-time Hub Bell watcher + enabled feature handlers.
pub async fn start_node(cfg: NodeRunConfig) -> Result<RunningNode, String> {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let (home, mut identity) = load_node_identity(cfg.home.as_deref(), cfg.name.as_deref())?;
    let explicit_cli_name = cfg
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some();
    let parsed_advertise_routes = parse_advertise_subnets(&cfg.advertise_routes)?;
    let advertise_route_strings: Vec<String> = parsed_advertise_routes
        .iter()
        .map(ToString::to_string)
        .collect();
    let mut capabilities = DeviceCapabilitiesDto::default();
    capabilities
        .extra
        .insert("node_flavor".to_owned(), json!(node_flavor()));
    capabilities
        .extra
        .insert("advertise_exit".to_owned(), json!(cfg.advertise_exit));
    capabilities
        .extra
        .insert("allow_jump_lan".to_owned(), json!(cfg.allow_jump_lan));
    capabilities.extra.insert(
        "hubnet_allow_inbound".to_owned(),
        json!(cfg.hubnet_allow_inbound),
    );
    capabilities.extra.insert(
        "advertise_routes".to_owned(),
        json!(advertise_route_strings),
    );

    #[cfg(feature = "port-forward")]
    {
        if !cfg.expose.is_empty() {
            let labels: Vec<String> = cfg.expose.iter().map(ExposeRule::display_label).collect();
            capabilities
                .extra
                .insert("exposed_ports".to_owned(), json!(labels));
        }
    }

    #[cfg(feature = "hands")]
    let hands_resolved = if cfg.enable_hands {
        let ws = if cfg.full_disk {
            astmora_hands::hands::resolve_default_full_disk_cwd(cfg.workspace.as_deref())
        } else {
            astmora_hands::hands::resolve_workspace(cfg.workspace.as_deref())
                .unwrap_or_else(|| home.clone())
        };
        let acp = astmora_acp::AcpRuntime::from_env();
        let acp_ids: Vec<String> = acp.list_agents().into_iter().map(|a| a.id).collect();
        capabilities.hands = true;
        capabilities.full_disk = cfg.full_disk;
        capabilities.acp_agents = acp_ids;
        capabilities
            .extra
            .insert("read_only".to_owned(), json!(cfg.read_only));
        capabilities
            .extra
            .insert("workspace".to_owned(), json!(ws.display().to_string()));
        Some((ws, acp))
    } else {
        None
    };

    #[cfg(feature = "remote-control")]
    {
        if cfg.enable_control {
            astmora_control::init_platform_desktop();
            capabilities
                .extra
                .insert("control_v1".to_owned(), json!(true));
            capabilities
                .extra
                .insert("webrtc_v1".to_owned(), json!(true));
        }
    }

    let hub_client = HubClient::new(cfg.hub_url.clone(), identity.secret_key.clone())
        .map_err(|e| format!("create HubClient failed: {e}"))?;
    let clean_hub_key = cfg
        .hub_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    hub_client.set_access_key(clean_hub_key.clone());

    let reg_req = RegisterDeviceRequest {
        name: identity.name.clone(),
        legacy_device_id: identity.legacy_device_id.clone(),
        machine_id: compute_machine_id(&home),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        app_version: format!("astmora-node/{}", env!("CARGO_PKG_VERSION")),
        capabilities: capabilities.clone(),
    };

    let (session_token, dev) = match (cfg.account.as_deref(), cfg.password.as_deref()) {
        (Some(handle), Some(password)) => {
            let clean_handle = handle.trim();
            let auth = if cfg.register_account {
                match hub_client.register_account(clean_handle, password).await {
                    Ok(a) => a,
                    Err(_) => hub_client
                        .login(clean_handle, password)
                        .await
                        .map_err(|e| format!("account login/register failed: {e}"))?,
                }
            } else {
                hub_client
                    .login(clean_handle, password)
                    .await
                    .map_err(|e| format!("account login failed: {e}"))?
            };
            hub_client.set_session_token(Some(auth.session_token.clone()));
            let dev = hub_client
                .register_device(&reg_req)
                .await
                .map_err(|e| format!("register device with account failed: {e}"))?;
            (Some(auth.session_token), dev)
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err("both --account and --password must be provided together".into());
        }
        (None, None) => {
            let dev = hub_client
                .enroll_device(&reg_req)
                .await
                .map_err(|e| format!("enroll device with Hub failed: {e}"))?;
            (None, dev)
        }
    };
    let mesh_ip = dev.mesh_ip.clone();
    let mut mesh_domain = dev.mesh_domain.clone();
    if let Some(desired_domain) = cfg
        .mesh_domain
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let desired_lc = desired_domain.to_ascii_lowercase();
        if mesh_domain.as_deref() != Some(desired_lc.as_str()) {
            match hub_client
                .set_device_mesh_domain(&dev.node_id, Some(&desired_lc))
                .await
            {
                Ok(updated_dev) => {
                    info!(
                        domain = ?updated_dev.mesh_domain,
                        "claimed private HubNet mesh_domain on Hub"
                    );
                    mesh_domain = updated_dev.mesh_domain;
                }
                Err(err) => {
                    warn!(domain = %desired_lc, %err, "failed to claim requested --domain on Hub");
                }
            }
        }
    }
    let hubnet_cfg = hub_client
        .hub_info()
        .await
        .map(|i| i.hubnet)
        .unwrap_or_default();
    if explicit_cli_name && dev.name.trim() != identity.name.trim() {
        let patch = PatchDeviceRequest {
            name: Some(identity.name.clone()),
            capabilities: None,
        };
        if let Err(err) = hub_client.patch_device(&dev.node_id, &patch).await {
            warn!(%err, "failed to push explicit CLI --name update to Hub");
        }
    } else if !explicit_cli_name
        && !dev.name.trim().is_empty()
        && dev.name.trim() != identity.name.trim()
    {
        identity.name = dev.name.trim().chars().take(64).collect();
        if let Err(err) = save_device_keypair(&device_key_path(&home), &identity) {
            warn!(%err, "failed to persist Hub-customized device name locally");
        }
    }

    // Startup fixed invite code auto-join (idempotent on repeated boots!).
    let join_codes = parse_join_codes(&cfg.join_codes);
    let mut joined_groups = Vec::new();
    let mut join_failures: Vec<(String, String)> = Vec::new();
    for code in &join_codes {
        match hub_client.join_mesh_group(code).await {
            Ok(group) => {
                info!(
                    group_id = %group.id,
                    group_name = %group.name,
                    members = group.member_count,
                    "joined Mesh group via startup fixed invite code"
                );
                if !joined_groups.iter().any(|g: &MeshGroupView| g.id == group.id) {
                    joined_groups.push(group);
                }
            }
            Err(err) => {
                warn!(code = %code, %err, "failed to join Mesh group with startup invite code");
                join_failures.push((code.clone(), err.to_string()));
            }
        }
    }

    if !join_failures.is_empty() {
        let existing_groups = hub_client
            .list_mesh_groups()
            .await
            .map(|r| r.groups)
            .unwrap_or_default();
        if cfg.strict_join || existing_groups.is_empty() {
            let summary = join_failures
                .iter()
                .map(|(c, e)| format!("{c}: {e}"))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!("startup fixed invite join failed ({summary})"));
        }
        warn!(
            existing_group_count = existing_groups.len(),
            "continuing boot despite stale/rotated startup invite code because node already belongs to active Mesh group(s)"
        );
        for g in existing_groups {
            if !joined_groups.iter().any(|x| x.id == g.id) {
                joined_groups.push(g);
            }
        }
    } else if joined_groups.is_empty() {
        if let Ok(resp) = hub_client.list_mesh_groups().await {
            joined_groups = resp.groups;
        }
    }

    let xfer_dir = cfg.xfer_dir.unwrap_or_else(|| home.join("mesh-xfer"));
    let mut mesh_cfg = MeshNodeConfig::new(cfg.hub_url.clone(), identity.clone(), xfer_dir);
    mesh_cfg.capabilities = capabilities;
    mesh_cfg.max_xfer_bytes = cfg.max_xfer_bytes;
    mesh_cfg.force_relay_only = cfg.force_relay_only;
    mesh_cfg.quic_port = cfg.quic_port;
    mesh_cfg.relay_url = cfg.relay_url;

    let mesh_node = MeshNode::start_with_session(mesh_cfg, session_token)
        .await
        .map_err(|e| format!("start MeshNode failed: {e}"))?;
    mesh_node.hub_client().set_access_key(clean_hub_key.clone());

    let inbound_forward_counters = Arc::new(TrafficCounters::default());
    let forward_policy = Arc::new(RwLock::new(ForwardServerPolicy {
        advertise_exit: cfg.advertise_exit,
        allow_jump_lan: cfg.allow_jump_lan,
        advertise_routes: parsed_advertise_routes,
        web_ui_ingress_port: None,
        capture_proxy_port: None,
    }));
    let has_mesh_forward =
        cfg.advertise_exit || cfg.allow_jump_lan || !advertise_route_strings.is_empty();

    #[cfg(feature = "port-forward")]
    {
        if !cfg.expose.is_empty() || has_mesh_forward {
            mesh_node.set_forward_handler(Some(forward::build_unified_forward_handler(
                cfg.expose.clone(),
                Arc::clone(&forward_policy),
                Arc::clone(&inbound_forward_counters),
            )));
        }
    }
    #[cfg(not(feature = "port-forward"))]
    {
        if has_mesh_forward {
            mesh_node.set_forward_handler(Some(astmora_mesh::mesh_forward_handler(
                Arc::clone(&forward_policy),
                Arc::clone(&inbound_forward_counters),
            )));
        }
    }

    #[cfg(feature = "hands")]
    {
        if let Some((ws, acp)) = hands_resolved {
            mesh_node.set_workbench_handler(Some(hands_host::build_hands_workbench_handler(
                identity.name.clone(),
                ws,
                cfg.full_disk,
                cfg.read_only,
                acp,
            )));
        }
    }

    #[cfg(feature = "remote-control")]
    let (control_state, initial_one_time_code, initial_permanent_code) = if cfg.enable_control {
        let ctrl_state = StandaloneNodeControlState::new(
            identity.node_id_str(),
            mesh_node.hub_signing_key(),
        );
        mesh_node.set_control_handler(Some(control_host::build_control_handler(Arc::clone(
            &ctrl_state,
        ))));

        let mut ot_code = None;
        let mut perm_code = None;
        if cfg.init_one_time_code {
            match mesh_node
                .hub_client()
                .refresh_control_invite(ControlInviteKind::OneTime)
                .await
            {
                Ok(v) => ot_code = v.code,
                Err(err) => warn!(%err, "failed to initialize one-time remote control code"),
            }
        }
        if cfg.init_permanent_code {
            match mesh_node
                .hub_client()
                .refresh_control_invite(ControlInviteKind::Permanent)
                .await
            {
                Ok(v) => {
                    let _ = ctrl_state.sync_permanent_policy(v.version, v.enabled);
                    perm_code = v.code;
                }
                Err(err) => warn!(%err, "failed to initialize permanent remote control code"),
            }
        }
        if let Ok(invites) = mesh_node.hub_client().get_control_invites().await {
            if let Some(ref perm) = invites.permanent {
                let _ = ctrl_state.sync_permanent_policy(perm.version, perm.enabled);
                if perm_code.is_none() {
                    perm_code = control_host::unseal_control_code(
                        &identity.secret_key,
                        ControlInviteKind::Permanent,
                        perm.code_sealed.as_deref(),
                    );
                }
            }
            if ot_code.is_none() {
                if let Some(ref ot) = invites.one_time {
                    ot_code = control_host::unseal_control_code(
                        &identity.secret_key,
                        ControlInviteKind::OneTime,
                        ot.code_sealed.as_deref(),
                    );
                }
            }
        }
        (Some(ctrl_state), ot_code, perm_code)
    } else {
        (None, None, None)
    };

    let _ = mesh_node.sync_authorizations().await;

    #[cfg(feature = "relay")]
    let running_relay = if let Some(relay_cfg) = cfg.relay {
        let cert_dir = home.join("relay-certs");
        let r = RunningNodeRelay::start(
            relay_cfg,
            identity.node_id_str(),
            &cert_dir,
            Arc::clone(mesh_node.authorizer()),
            Arc::clone(mesh_node.hub_client()),
        )
        .await?;
        Some(r)
    } else {
        None
    };

    let _ = mesh_node.sync_relays().await;
    let _ = mesh_node.publish_now().await;

    let node_arc = Arc::new(mesh_node);
    let dns_router = Arc::new(RwLock::new(ExitProxyRouter::default()));
    let dns_resolver = Arc::new(MeshDnsResolver::new(Arc::clone(&dns_router), None));
    dns_resolver.set_node(Some(Arc::clone(&node_arc)));
    dns_resolver.set_hubnet_config(hubnet_cfg.clone());
    let self_ip_parsed = mesh_ip.as_deref().and_then(|s| s.parse::<Ipv4Addr>().ok());
    dns_resolver.set_self_record(Some(identity.name.clone()), self_ip_parsed);
    dns_resolver.set_self_domain(mesh_domain.clone(), self_ip_parsed);

    let mut dns_server: Option<MeshDnsServer> = None;
    let tun_handle = if cfg.enable_tun {
        let self_ip_str = mesh_ip.as_deref().ok_or_else(|| {
            "Hub did not assign a virtual mesh IP (10.123.45.0/24); upgrade astmora-hub first"
                .to_owned()
        })?;
        let self_ip: Ipv4Addr = self_ip_str
            .parse()
            .map_err(|e| format!("invalid mesh_ip '{self_ip_str}': {e}"))?;
        let if_name = cfg
            .tun_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(ASTMORA_MESH_DEFAULT_TUN_NAME);
        let handle = Arc::new(
            MeshTunRouter::start_system(Arc::clone(&node_arc), self_ip, if_name)
                .map_err(|e| format!("failed to start L3 TUN '{if_name}' ({self_ip}): {e}"))?,
        );
        handle
            .set_hubnet_policy(hubnet_cfg.enabled, cfg.hubnet_allow_inbound)
            .await;
        dns_resolver.set_tun_handle(Some(Arc::downgrade(&handle)));
        if let Ok(resp) = node_arc.hub_client().list_nodes().await {
            let local_id = identity.node_id_str();
            let mut peers: Vec<(EndpointId, Ipv4Addr)> = Vec::new();
            let mut peer_domains: Vec<(String, Ipv4Addr)> = Vec::new();
            let mut peer_names = std::collections::HashMap::new();
            for n in resp.nodes {
                if n.node_id == local_id
                    || !matches!(n.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
                {
                    continue;
                }
                let Some(ep) = n.node_id.parse::<EndpointId>().ok() else {
                    continue;
                };
                let Some(ip) = n.mesh_ip.as_deref().and_then(|s| s.parse::<Ipv4Addr>().ok()) else {
                    continue;
                };
                peers.push((ep, ip));
                let name_lc = n.name.trim().to_ascii_lowercase();
                if !name_lc.is_empty() {
                    peer_names.insert(name_lc, ep);
                }
                if let Some(dom) = n.mesh_domain.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    peer_domains.push((dom.to_ascii_lowercase(), ip));
                }
            }
            handle.update_peers(&peers).await;
            dns_resolver.update_peers(&peers);
            dns_resolver.update_peer_domains(&peer_domains);
            if let Ok(mut r) = dns_router.write() {
                r.peer_names = peer_names;
            }
        }

        // Start lightweight private wildcard DNS listener if explicitly requested via `--dns-bind`
        // OR automatically on Linux hosts where `systemd-resolved` is active (routing ONLY
        // `~astmora` and `~<hubnet_suffix>` so normal internet DNS is untouched).
        let explicit_dns = cfg
            .dns_bind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let auto_resolved = explicit_dns.is_none() && bell::is_systemd_resolved_active();
        let bind_target = explicit_dns.or_else(|| auto_resolved.then(|| format!("{self_ip}:53")));
        if let Some(bind_addr) = bind_target {
            match MeshDnsServer::start(&bind_addr, Arc::clone(&dns_resolver)).await {
                Ok(srv) => {
                    let bound = srv.local_addr();
                    info!(%bound, "started private wildcard Mesh DNS server");
                    if bound.port() == 53 {
                        bell::configure_systemd_resolved_split_dns(
                            if_name,
                            bound.ip(),
                            &hubnet_cfg,
                        );
                    }
                    dns_server = Some(srv);
                }
                Err(err) => {
                    debug!(%bind_addr, %err, "skipped private wildcard Mesh DNS listener");
                }
            }
        }
        Some(handle)
    } else {
        None
    };

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let bell_task = bell::spawn_hub_bell_loop(bell::BellTaskParams {
        hub_url: cfg.hub_url,
        secret_key: identity.secret_key.clone(),
        local_node_id: identity.node_id_str(),
        access_key: clean_hub_key,
        node: Arc::clone(&node_arc),
        tun: tun_handle.clone(),
        dns_resolver: Some(Arc::clone(&dns_resolver)),
        dns_router: Some(Arc::clone(&dns_router)),
        dns_bound_ip: dns_server
            .as_ref()
            .filter(|s| s.local_addr().port() == 53)
            .map(|s| s.local_addr().ip()),
        hubnet_allow_inbound: cfg.hubnet_allow_inbound,
        #[cfg(feature = "remote-control")]
        control_state: control_state.clone(),
        shutdown_rx,
    });

    #[cfg(feature = "ingress")]
    let running_ingress = if let Some(ingress_cfg) = cfg.ingress {
        Some(ingress_host::start_node_ingress(Arc::clone(&node_arc), ingress_cfg).await?)
    } else {
        None
    };

    Ok(RunningNode {
        identity,
        home,
        mesh_ip,
        mesh_domain,
        hubnet: hubnet_cfg,
        hubnet_allow_inbound: cfg.hubnet_allow_inbound,
        node: node_arc,
        tun: tun_handle,
        dns_server,
        inbound_forward_counters,
        advertise_exit: cfg.advertise_exit,
        advertise_routes: advertise_route_strings,
        allow_jump_lan: cfg.allow_jump_lan,
        joined_groups,
        #[cfg(feature = "ingress")]
        ingress: running_ingress,
        #[cfg(feature = "relay")]
        relay: running_relay,
        #[cfg(feature = "remote-control")]
        control_state,
        #[cfg(feature = "remote-control")]
        initial_one_time_code,
        #[cfg(feature = "remote-control")]
        initial_permanent_code,
        shutdown_tx,
        bell_task,
    })
}

fn strip_systemd_control_chars(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect()
}

fn quote_systemd_exec_arg(raw: &str) -> String {
    let clean = strip_systemd_control_chars(raw);
    let is_safe_unquoted = !clean.is_empty()
        && clean.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | '@' | ',' | '+')
        });
    if is_safe_unquoted {
        return clean;
    }
    let mut out = String::with_capacity(clean.len() + 2);
    out.push('"');
    for c in clean.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '$' => out.push_str("$$"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn escape_systemd_env_value(raw: &str) -> String {
    let clean = strip_systemd_control_chars(raw);
    let mut out = String::with_capacity(clean.len());
    for c in clean.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out
}

/// Renders a ready-to-install Linux `systemd` service unit for `astmora-node`.
pub fn render_systemd_unit(
    bin_path: &str,
    hub_url: &str,
    name: Option<&str>,
    home_dir: &str,
    join_codes: &[String],
    hub_key: Option<&str>,
    expose: &[String],
    extra_args: &[String],
) -> String {
    let mut exec_parts = vec![
        quote_systemd_exec_arg(bin_path),
        "run".to_owned(),
        "--hub".to_owned(),
        quote_systemd_exec_arg(hub_url),
        "--home".to_owned(),
        quote_systemd_exec_arg(home_dir),
    ];
    if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
        exec_parts.push("--name".to_owned());
        exec_parts.push(quote_systemd_exec_arg(n));
    }
    for exp in expose {
        exec_parts.push("--expose".to_owned());
        exec_parts.push(quote_systemd_exec_arg(exp));
    }
    for arg in extra_args {
        exec_parts.push(quote_systemd_exec_arg(arg));
    }

    let mut env_lines = Vec::new();
    if !join_codes.is_empty() {
        let joined = escape_systemd_env_value(&join_codes.join(","));
        env_lines.push(format!("Environment=\"ASTMORA_JOIN_CODES={joined}\""));
    }
    if let Some(k) = hub_key.map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = escape_systemd_env_value(k);
        env_lines.push(format!("Environment=\"ASTMORA_HUB_KEY={escaped}\""));
    }
    let env_block = if env_lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", env_lines.join("\n"))
    };

    format!(
        "[Unit]\n\
Description=Astmora Lightweight Mesh Node ({flavor})\n\
After=network-online.target\n\
Wants=network-online.target\n\
\n\
[Service]\n\
Type=simple\n\
{env_block}ExecStart={exec}\n\
Restart=always\n\
RestartSec=3\n\
LimitNOFILE=65536\n\
\n\
[Install]\n\
WantedBy=multi-user.target\n",
        flavor = node_flavor(),
        env_block = env_block,
        exec = exec_parts.join(" "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_join_codes_splits_normalizes_and_dedups() {
        let parsed = parse_join_codes(&[
            " mg-prod-01 , MG-PROD-02 ".into(),
            "mg-prod-01;MG-EDGE-03".into(),
            "   ".into(),
        ]);
        assert_eq!(parsed, vec!["MG-PROD-01", "MG-PROD-02", "MG-EDGE-03"]);
    }

    #[test]
    fn systemd_unit_contains_env_and_exec() {
        let unit = render_systemd_unit(
            "/usr/local/bin/astmora-node",
            "https://hub.example.com",
            Some("prod-api-01"),
            "/var/lib/astmora-node",
            &["MG-PROD-01".into(), "MG-OPS-02".into()],
            Some("secret-key"),
            &["ssh=127.0.0.1:22".into()],
            &[],
        );
        assert!(unit.contains("ASTMORA_JOIN_CODES=MG-PROD-01,MG-OPS-02"));
        assert!(unit.contains("ASTMORA_HUB_KEY=secret-key"));
        assert!(unit.contains("--expose ssh=127.0.0.1:22"));
        assert!(unit.contains("--name prod-api-01"));
    }

    #[test]
    fn systemd_unit_sanitizes_newlines_and_quotes_special_args() {
        let unit = render_systemd_unit(
            "/opt/my app/astmora-node",
            "https://hub.example.com",
            Some("node \"1\" %n $HOME\nExecStartPost=/bin/evil"),
            "/var/lib/astmora node",
            &["MG-1\nExecStartPre=/bin/pwn".into()],
            Some("sec\"ret%key\r\nUser=root"),
            &[],
            &[],
        );
        assert!(!unit.lines().any(|l| l.starts_with("ExecStartPost=")));
        assert!(!unit.lines().any(|l| l.starts_with("ExecStartPre=")));
        assert!(!unit.lines().any(|l| l.starts_with("User=root")));
        assert!(unit.contains("\"/opt/my app/astmora-node\""));
        assert!(unit.contains("\"/var/lib/astmora node\""));
        assert!(unit.contains("\"node \\\"1\\\" %%n $$HOMEExecStartPost=/bin/evil\""));
        assert!(unit.contains("Environment=\"ASTMORA_HUB_KEY=sec\\\"ret%%keyUser=root\""));
    }
}
