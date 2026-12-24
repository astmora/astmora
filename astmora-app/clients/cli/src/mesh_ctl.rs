use std::{
    io::{IsTerminal, Write},
    path::Path,
    time::Duration,
};

use astmora_mesh::{
    proto::{
        NodeListResponse, NodeSummary, PairInviteMode, PeerGrantView, PeerGrantsResponse,
        PeerRelation,
    },
    PathKind, PingReport,
};
use astmora_server::mesh::{MeshPairInviteView, MeshStatusView, MeshTunnelResponse};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::cli::{MeshAction, MeshGrantsAction, MeshPairAction, MeshTunnelAction};

pub fn is_loopback_base(base: &str) -> bool {
    let trimmed = base.trim();
    if trimmed.is_empty() {
        return false;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let Ok(parsed) = reqwest::Url::parse(&with_scheme) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let clean = host.trim_start_matches('[').trim_end_matches(']');
    if clean.eq_ignore_ascii_case("localhost") {
        return true;
    }
    clean
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn encode_path_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

pub async fn ensure_local_mesh_daemon(home: &Path, base: &str) -> Result<(), String> {
    if is_loopback_base(base)
        && !crate::cli::ensure_local_server_if_needed_with_home(base, Some(home), true).await
    {
        return Err(format!(
            "无法启动或连接本地 Daemon {base}（可先运行 `astmora daemon start` 检查日志）"
        ));
    }
    Ok(())
}

pub(crate) fn http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))
}

pub(crate) async fn send_json<T: DeserializeOwned>(
    req: reqwest::RequestBuilder,
    base: &str,
    action_desc: &str,
) -> Result<T, String> {
    let resp = req
        .send()
        .await
        .map_err(|e| format!("{action_desc}失败（无法连接 {base}）：{e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .or_else(|| v.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|s| !s.is_empty())
            .unwrap_or(text);
        return Err(format!("{action_desc}失败（HTTP {status}）：{detail}"));
    }
    serde_json::from_str::<T>(&text).map_err(|e| format!("解析{action_desc}响应失败：{e}"))
}

pub fn short_node_id(id: &str) -> String {
    let clean = id.trim();
    if clean.len() <= 14 {
        clean.to_owned()
    } else {
        format!("{}..{}", &clean[..8], &clean[clean.len() - 4..])
    }
}

pub fn format_path_kind(kind: &PathKind) -> String {
    match kind {
        PathKind::Direct(addr) => format!("direct ({addr})"),
        PathKind::Relay(url) => format!("relay ({url})"),
        PathKind::Unknown => "unknown".to_owned(),
    }
}

pub fn path_kind_label(kind: &PathKind) -> &'static str {
    match kind {
        PathKind::Direct(_) => "direct",
        PathKind::Relay(_) => "relay",
        PathKind::Unknown => "unknown",
    }
}

pub async fn fetch_mesh_status(base: &str) -> Result<MeshStatusView, String> {
    let clean = base.trim().trim_end_matches('/');
    let client = http_client(8)?;
    send_json(
        client.get(format!("{clean}/api/mesh/status")),
        clean,
        "查询 Mesh 状态",
    )
    .await
}

pub async fn fetch_mesh_nodes(base: &str) -> Result<Vec<NodeSummary>, String> {
    let clean = base.trim().trim_end_matches('/');
    let client = http_client(12)?;
    let resp: NodeListResponse = send_json(
        client.get(format!("{clean}/api/mesh/nodes")),
        clean,
        "查询 Mesh 节点列表",
    )
    .await?;
    Ok(resp.nodes)
}

pub fn match_mesh_node<'a>(nodes: &'a [NodeSummary], query: &str) -> Option<&'a NodeSummary> {
    let needle = query.trim();
    if needle.is_empty() {
        return None;
    }
    // Prefer exact node_id, then unique >=8-char node_id prefix, then name (preferring online).
    if let Some(exact) = nodes
        .iter()
        .find(|n| n.node_id.eq_ignore_ascii_case(needle))
    {
        return Some(exact);
    }
    if needle.len() >= 8 {
        let needle_lower = needle.to_ascii_lowercase();
        let prefix_matches: Vec<&NodeSummary> = nodes
            .iter()
            .filter(|n| n.node_id.to_ascii_lowercase().starts_with(&needle_lower))
            .collect();
        if prefix_matches.len() == 1 {
            return Some(prefix_matches[0]);
        }
    }
    nodes
        .iter()
        .find(|n| n.online && n.name.eq_ignore_ascii_case(needle))
        .or_else(|| nodes.iter().find(|n| n.name.eq_ignore_ascii_case(needle)))
}

pub async fn resolve_mesh_node(base: &str, query: &str) -> Result<Option<NodeSummary>, String> {
    let nodes = fetch_mesh_nodes(base).await?;
    Ok(match_mesh_node(&nodes, query).cloned())
}

async fn resolve_mesh_node_id(base: &str, target: &str) -> Result<String, String> {
    let clean = target.trim();
    if clean.is_empty() {
        return Err("请提供节点名称或 Node ID".into());
    }
    if let Some(node) = resolve_mesh_node(base, clean).await? {
        return Ok(node.node_id);
    }
    if clean.len() == 64 && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(clean.to_owned());
    }
    Err(format!(
        "未在 Mesh 目录中找到节点：{clean}（可先运行 `astmora mesh nodes` 查看在线设备）"
    ))
}

pub async fn ping_mesh_node(base: &str, node_id: &str) -> Result<PingReport, String> {
    let clean = base.trim().trim_end_matches('/');
    let client = http_client(15)?;
    let encoded_id = encode_path_segment(node_id.trim());
    send_json(
        client.post(format!("{clean}/api/mesh/ping/{encoded_id}")),
        clean,
        "Mesh Ping",
    )
    .await
}

pub async fn open_mesh_tunnel(base: &str, node_id: &str) -> Result<MeshTunnelResponse, String> {
    let clean = base.trim().trim_end_matches('/');
    let client = http_client(15)?;
    send_json(
        client
            .post(format!("{clean}/api/mesh/tunnels/open"))
            .json(&json!({ "node_id": node_id.trim() })),
        clean,
        "开启 Mesh 隧道",
    )
    .await
}

pub async fn close_mesh_tunnel(base: &str, node_id: &str) -> Result<Value, String> {
    let clean = base.trim().trim_end_matches('/');
    let client = http_client(10)?;
    let encoded_id = encode_path_segment(node_id.trim());
    send_json(
        client.delete(format!("{clean}/api/mesh/tunnels/{encoded_id}")),
        clean,
        "关闭 Mesh 隧道",
    )
    .await
}

pub async fn redeem_mesh_pair(base: &str, code_or_uri: &str) -> Result<PeerGrantView, String> {
    let clean = base.trim().trim_end_matches('/');
    let client = http_client(15)?;
    send_json(
        client
            .post(format!("{clean}/api/mesh/pair/redeem"))
            .json(&json!({ "code_or_uri": code_or_uri.trim() })),
        clean,
        "兑换 Mesh 配对码",
    )
    .await
}

#[cfg(unix)]
struct TerminalEchoGuard {
    fd: libc::c_int,
    orig: libc::termios,
    active: bool,
}

#[cfg(unix)]
impl TerminalEchoGuard {
    fn disable_echo() -> Self {
        use std::os::fd::AsRawFd;
        let fd = std::io::stdin().as_raw_fd();
        let mut orig: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut orig) } != 0 {
            return Self {
                fd,
                orig,
                active: false,
            };
        }
        let mut no_echo = orig;
        no_echo.c_lflag &= !libc::ECHO;
        let active = unsafe { libc::tcsetattr(fd, libc::TCSANOW, &no_echo) } == 0;
        Self { fd, orig, active }
    }
}

#[cfg(unix)]
impl Drop for TerminalEchoGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig);
            }
        }
    }
}

fn resolve_password(explicit: Option<String>) -> Result<String, String> {
    if let Some(pw) = explicit.filter(|s| !s.is_empty()) {
        return Ok(pw);
    }
    if let Ok(env_pw) = std::env::var("ASTMORA_HUB_PASSWORD") {
        if !env_pw.is_empty() {
            return Ok(env_pw);
        }
    }
    if std::io::stdin().is_terminal() {
        print!("Hub 密码: ");
        let _ = std::io::stdout().flush();
        #[cfg(unix)]
        let echo_guard = TerminalEchoGuard::disable_echo();
        let mut line = String::new();
        let read_res = std::io::stdin().read_line(&mut line);
        #[cfg(unix)]
        drop(echo_guard);
        println!();
        read_res.map_err(|e| format!("读取密码输入失败：{e}"))?;
        let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
    }
    Err("缺少密码：请传 --password <密码> 或设置 ASTMORA_HUB_PASSWORD".into())
}

fn print_status(status: &MeshStatusView) {
    let identity_label = match status.auth_mode.as_str() {
        "account" => status
            .account_handle
            .as_deref()
            .map(|h| format!("账号 {h}"))
            .unwrap_or_else(|| "Hub 账号".to_owned()),
        _ => "未登录（单机模式；运行 `astmora mesh login <账号>` 开启组网）".to_owned(),
    };
    println!(
        "Astmora Mesh 状态\n  节点 ID:  {}\n  设备名:   {}\n  状态:     {}\n  Hub 地址: {}\n  身份模式: {}\n  Relay:    {}",
        status.node_id,
        status.device_name,
        status.status,
        status.hub_url,
        identity_label,
        status.relay_url.as_deref().unwrap_or("-"),
    );
    if let Some(ip) = status.mesh_ip.as_deref().filter(|s| !s.is_empty()) {
        println!("  组网 IP:  {ip}");
    }
    if status.tun.running {
        let tun_ip = status
            .tun
            .mesh_ip
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| status.mesh_ip.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or(&status.tun.cidr);
        let addr_label = if tun_ip.contains('/') {
            tun_ip.to_owned()
        } else {
            format!("{tun_ip}/24")
        };
        println!(
            "  虚拟网卡: 运行中 ({} · {} · {} 台同组路由)",
            status.tun.interface_name, addr_label, status.tun.peer_count
        );
    } else if status.tun.enabled {
        let err_suffix = status
            .tun
            .last_error
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|e| format!("（{e}）"))
            .unwrap_or_default();
        println!("  虚拟网卡: 已启用但未运行{err_suffix}");
    } else if let Some(err) = status.tun.last_error.as_deref().filter(|s| !s.is_empty()) {
        println!("  虚拟网卡: 未开启（上次提示：{err}）");
    } else {
        println!("  虚拟网卡: 未开启");
    }
    if let Some(err) = status.last_error.as_deref().filter(|s| !s.is_empty()) {
        println!("  最近错误: {err}");
    }
    if !status.active_tunnels.is_empty() {
        println!("  活跃隧道 ({})：", status.active_tunnels.len());
        for t in &status.active_tunnels {
            println!("    - {} → {}", short_node_id(&t.node_id), t.local_url);
        }
    }
}

async fn run_anonymous_connect(
    _clean_base: &str,
    _hub_url: Option<String>,
    _device_name: Option<String>,
    _access_key: Option<String>,
    _json_out: bool,
) -> Result<(), String> {
    Err("已关闭免账号匿名组网模式，单机使用无需登录；如需组网请运行 `astmora mesh login <账号>` 或 `astmora mesh register <账号>`".into())
}

async fn run_hub_auth(
    clean_base: &str,
    register: bool,
    hub_url: Option<String>,
    handle: String,
    password: Option<String>,
    device_name: Option<String>,
    json_out: bool,
) -> Result<(), String> {
    let pw = resolve_password(password)?;
    let path = if register {
        "/api/mesh/hub/register"
    } else {
        "/api/mesh/hub/login"
    };
    let action_desc = if register {
        "注册并绑定 Astmora Hub"
    } else {
        "登录并绑定 Astmora Hub"
    };
    let client = http_client(15)?;
    let status: MeshStatusView = send_json(
        client.post(format!("{clean_base}{path}")).json(&json!({
            "hub_url": hub_url,
            "handle": handle,
            "password": pw,
            "device_name": device_name,
        })),
        clean_base,
        action_desc,
    )
    .await?;
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&status).unwrap_or_else(|_| "{}".into())
        );
    } else {
        print_status(&status);
    }
    Ok(())
}

pub async fn run_mesh(home: &Path, base: &str, action: MeshAction) -> Result<(), String> {
    let clean = base.trim().trim_end_matches('/');
    ensure_local_mesh_daemon(home, clean).await?;

    match action {
        MeshAction::Status { json } => {
            let status = fetch_mesh_status(clean).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&status).unwrap_or_else(|_| "{}".into())
                );
            } else {
                print_status(&status);
            }
            Ok(())
        }
        MeshAction::Connect {
            hub_url,
            device_name,
            access_key,
            json,
        } => run_anonymous_connect(clean, hub_url, device_name, access_key, json).await,
        MeshAction::Register {
            hub_url,
            handle,
            password,
            device_name,
            json,
        } => run_hub_auth(clean, true, hub_url, handle, password, device_name, json).await,
        MeshAction::Login {
            hub_url,
            handle,
            password,
            device_name,
            json,
        } => run_hub_auth(clean, false, hub_url, handle, password, device_name, json).await,
        MeshAction::Logout => {
            let client = http_client(10)?;
            let status: MeshStatusView = send_json(
                client.post(format!("{clean}/api/mesh/hub/logout")),
                clean,
                "退出 Astmora Hub",
            )
            .await?;
            println!("已解除本机 Hub 登录绑定（节点 {}，状态={}）", short_node_id(&status.node_id), status.status);
            Ok(())
        }
        MeshAction::Nodes { json } => {
            let nodes = fetch_mesh_nodes(clean).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "nodes": nodes }))
                        .unwrap_or_else(|_| "{}".into())
                );
                return Ok(());
            }
            if nodes.is_empty() {
                println!("未发现可访问的 Mesh 节点（运行 `astmora mesh pair --owner` 在另一台设备配对加入）。");
                return Ok(());
            }
            println!("Astmora Mesh 可达节点 ({})：", nodes.len());
            for n in &nodes {
                let marker = if n.online { "● 在线" } else { "○ 离线" };
                let relation = match n.relation {
                    PeerRelation::SelfAccount => "同主人设备",
                    PeerRelation::MeshGroup => "同 Mesh 分组设备",
                    PeerRelation::PeerGrant => "单次跨端授权",
                    PeerRelation::GroupPeer => "协作群成员",
                };
                let arch_info = match (n.os.is_empty(), n.arch.is_empty()) {
                    (false, false) => format!("{}/{}", n.os, n.arch),
                    (false, true) => n.os.clone(),
                    _ => "-".to_owned(),
                };
                let ip_seg = n
                    .mesh_ip
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|ip| format!("  ip={ip}"))
                    .unwrap_or_default();
                println!(
                    "  {marker}  {}  [{}] ({}){ip_seg}  {}  last_seen={}",
                    n.name,
                    relation,
                    short_node_id(&n.node_id),
                    arch_info,
                    n.last_seen_at
                );
            }
            println!("提示：运行 `astmora attach --host <节点名或ID>` 或 `astmora mesh ping <节点>`");
            Ok(())
        }
        MeshAction::Ping { target, json } => {
            let node_id = resolve_mesh_node_id(clean, &target).await?;
            let report = ping_mesh_node(clean, &node_id).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into())
                );
            } else {
                println!(
                    "Mesh Ping {} 成功\n  往返延迟: {} ms\n  连接路径: {}\n  对端观测: {}",
                    short_node_id(&node_id),
                    report.rtt_ms,
                    format_path_kind(&report.path_kind),
                    if report.server_observed_path.is_empty() {
                        "-"
                    } else {
                        report.server_observed_path.as_str()
                    }
                );
            }
            Ok(())
        }
        MeshAction::Pair(MeshPairAction::Create {
            scopes,
            ttl_secs,
            same_owner,
            json,
        }) => {
            let mode = if same_owner {
                PairInviteMode::SameOwner
            } else {
                PairInviteMode::PeerGrant
            };
            let desc = if same_owner {
                "生成同主人设备添加二维码"
            } else {
                "生成 Mesh 跨端配对码"
            };
            let client = http_client(12)?;
            let invite: MeshPairInviteView = send_json(
                client.post(format!("{clean}/api/mesh/pair/create")).json(&json!({
                    "scopes": scopes,
                    "ttl_secs": ttl_secs,
                    "mode": mode,
                })),
                clean,
                desc,
            )
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&invite).unwrap_or_else(|_| "{}".into())
                );
            } else {
                println!("{}", invite.qr_ascii);
                let mode_desc = if invite.mode == PairInviteMode::SameOwner {
                    "同主人设备信任环（加入后自动互通）"
                } else {
                    "单次跨端授权"
                };
                println!(
                    "Mesh 配对码: {}\n配对模式:   {}\n有效期至:   {}\n授权范围:   {}\n配对链接:   {}\n对端兑换:   `astmora mesh pair redeem \"{}\"`",
                    invite.code,
                    mode_desc,
                    invite.expires_at,
                    invite.scopes.join(", "),
                    invite.pair_uri,
                    invite.pair_uri,
                );
            }
            Ok(())
        }
        MeshAction::Pair(MeshPairAction::Redeem { code_or_uri, json }) => {
            let grant = redeem_mesh_pair(clean, &code_or_uri).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&grant).unwrap_or_else(|_| "{}".into())
                );
            } else if grant.mode == PairInviteMode::SameOwner {
                println!(
                    "已加入同主人设备信任环\n  节点 A:   {}\n  本机节点: {}\n  授权范围: {}",
                    grant.owner_node_id,
                    grant.peer_node_id,
                    grant.scopes.join(", ")
                );
            } else {
                println!(
                    "Mesh 跨端配对成功\n  授权 ID:  {}\n  宿主节点: {}\n  本机节点: {}\n  授权范围: {}",
                    grant.id,
                    grant.owner_node_id,
                    grant.peer_node_id,
                    grant.scopes.join(", ")
                );
            }
            Ok(())
        }
        MeshAction::Grants(MeshGrantsAction::List { json }) => {
            let client = http_client(12)?;
            let resp: PeerGrantsResponse = send_json(
                client.get(format!("{clean}/api/mesh/grants")),
                clean,
                "查询 Mesh 授权列表",
            )
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&resp).unwrap_or_else(|_| "{}".into())
                );
                return Ok(());
            }
            if resp.grants.is_empty() {
                println!("暂无 Mesh 跨账号授权。");
                return Ok(());
            }
            println!("Mesh 跨账号授权 ({})：", resp.grants.len());
            for g in &resp.grants {
                let revoked = g
                    .revoked_at
                    .as_deref()
                    .map(|t| format!(" [已吊销 {t}]"))
                    .unwrap_or_default();
                println!(
                    "  - {}  owner={} → peer={}  scopes=[{}]{revoked}",
                    g.id,
                    short_node_id(&g.owner_node_id),
                    short_node_id(&g.peer_node_id),
                    g.scopes.join(",")
                );
            }
            Ok(())
        }
        MeshAction::Grants(MeshGrantsAction::Revoke(grant_id)) => {
            let client = http_client(10)?;
            let encoded_grant = encode_path_segment(grant_id.trim());
            let res: Value = send_json(
                client.delete(format!("{clean}/api/mesh/grants/{encoded_grant}")),
                clean,
                "吊销 Mesh 授权",
            )
            .await?;
            println!(
                "已吊销 Mesh 授权：{}",
                res.get("revoked")
                    .and_then(Value::as_str)
                    .unwrap_or(grant_id.trim())
            );
            Ok(())
        }
        MeshAction::Tunnel(MeshTunnelAction::Open { target, json }) => {
            let node_id = resolve_mesh_node_id(clean, &target).await?;
            let tunnel = open_mesh_tunnel(clean, &node_id).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&tunnel).unwrap_or_else(|_| "{}".into())
                );
            } else {
                println!(
                    "Mesh 回环隧道已开启\n  目标节点: {}\n  HTTP 地址: {}\n  WS 地址:   {}",
                    tunnel.node_id, tunnel.local_url, tunnel.ws_url
                );
            }
            Ok(())
        }
        MeshAction::Tunnel(MeshTunnelAction::Close { target, json }) => {
            let node_id = resolve_mesh_node_id(clean, &target).await?;
            let res = close_mesh_tunnel(clean, &node_id).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res).unwrap_or_else(|_| "{}".into())
                );
            } else {
                let closed = res.get("closed").and_then(Value::as_bool).unwrap_or(false);
                if closed {
                    println!("已关闭 Mesh 回环隧道：{}", short_node_id(&node_id));
                } else {
                    println!("节点 {} 当前没有活跃的 Mesh 回环隧道", short_node_id(&node_id));
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_loopback_base_validates_host_strictly() {
        assert!(is_loopback_base("http://127.0.0.1:8000"));
        assert!(is_loopback_base("https://127.0.1.1:8000/api"));
        assert!(is_loopback_base("http://localhost:8000"));
        assert!(is_loopback_base("http://[::1]:8000"));
        assert!(is_loopback_base("127.0.0.1:8000"));

        assert!(!is_loopback_base("http://127.evil.com"));
        assert!(!is_loopback_base("http://127.0.0.1.evil.com:8000"));
        assert!(!is_loopback_base("http://localhost.evil.com:8000"));
        assert!(!is_loopback_base("http://127.0.0.1@evil.com:8000"));
        assert!(!is_loopback_base("http://192.168.1.10:8000"));
        assert!(!is_loopback_base(""));
    }

    #[test]
    fn encode_path_segment_escapes_reserved_chars() {
        assert_eq!(encode_path_segment("abc-123_XYZ.0~"), "abc-123_XYZ.0~");
        assert_eq!(encode_path_segment("../admin?x=1#y"), "..%2Fadmin%3Fx%3D1%23y");
        assert_eq!(encode_path_segment("id with space"), "id%20with%20space");
    }
}
