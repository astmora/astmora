use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use astmora_server::daemon::{DaemonInfoView, PairExchangeResponse};
use base64::Engine;
use chrono::Utc;
use futures::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedEndpoint {
    pub url: String,
    pub kind: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedHost {
    pub id: String,
    pub daemon_id: String,
    pub name: String,
    #[serde(default)]
    pub endpoints: Vec<SavedEndpoint>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_token: Option<String>,
    #[serde(default)]
    pub moralink_asset_id: Option<String>,
    #[serde(default)]
    pub last_working_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_path_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_rtt_ms: Option<u64>,
    #[serde(default)]
    pub updated_at: String,
}

impl SavedHost {
    pub fn is_mesh(&self) -> bool {
        self.node_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
            && self.transport.as_deref().unwrap_or("mesh") == "mesh"
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HostStore {
    #[serde(default)]
    pub active_host: Option<String>,
    #[serde(default)]
    pub hosts: Vec<SavedHost>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedPairUri {
    pub daemon_id: String,
    pub name: String,
    pub code: String,
    pub urls: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedEndpoint {
    pub url: String,
    pub kind: String,
    pub latency_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiscoveredDaemon {
    pub daemon_id: String,
    pub name: String,
    pub ip: String,
    pub url: String,
    pub acp_agents: Vec<String>,
    pub moralink_asset_id: Option<String>,
}

pub fn hosts_file_path(home: &Path) -> PathBuf {
    home.join("hosts.json")
}

pub fn load_host_store(home: &Path) -> HostStore {
    let path = hosts_file_path(home);
    let Ok(raw) = fs::read_to_string(path) else {
        return HostStore::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_host_store(home: &Path, store: &HostStore) -> Result<(), String> {
    fs::create_dir_all(home).map_err(|e| format!("创建配置目录 {} 失败：{e}", home.display()))?;
    let body = serde_json::to_string_pretty(store)
        .map_err(|e| format!("序列化主机清单失败：{e}"))?;
    fs::write(hosts_file_path(home), body).map_err(|e| format!("保存主机清单失败：{e}"))
}

pub fn find_host<'a>(store: &'a HostStore, query: &str) -> Option<&'a SavedHost> {
    let needle = query.trim();
    if needle.is_empty() {
        return None;
    }
    store
        .hosts
        .iter()
        .find(|h| {
            h.id.eq_ignore_ascii_case(needle)
                || h.daemon_id.eq_ignore_ascii_case(needle)
                || h.name.eq_ignore_ascii_case(needle)
                || h.node_id
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(needle))
        })
        .or_else(|| {
            if needle.len() < 8 {
                return None;
            }
            let lower = needle.to_ascii_lowercase();
            let matches: Vec<&SavedHost> = store
                .hosts
                .iter()
                .filter(|h| {
                    h.node_id
                        .as_deref()
                        .is_some_and(|n| n.to_ascii_lowercase().starts_with(&lower))
                })
                .collect();
            (matches.len() == 1).then_some(matches[0])
        })
}

pub fn active_saved_host(home: &Path) -> Option<SavedHost> {
    let store = load_host_store(home);
    let active = store.active_host.as_deref()?;
    find_host(&store, active).cloned()
}

pub fn token_for_base(home: &Path, base: &str) -> Option<String> {
    let clean = base.trim().trim_end_matches('/');
    let store = load_host_store(home);
    for h in store.hosts {
        if let Some(tok) = h.device_token.as_deref().filter(|t| !t.trim().is_empty()) {
            if h.last_working_url.as_deref() == Some(clean)
                || h.endpoints
                    .iter()
                    .any(|e| e.url.trim_end_matches('/') == clean)
            {
                return Some(tok.to_owned());
            }
        }
    }
    None
}

pub fn parse_pair_uri(raw: &str) -> Result<ParsedPairUri, String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("astmora://pair?")
        .ok_or_else(|| "配对串必须以 astmora://pair? 开头".to_owned())?;

    let mut daemon_id = String::new();
    let mut name = String::new();
    let mut code = String::new();
    let mut urls_b64 = String::new();

    for pair in rest.split('&') {
        let mut iter = pair.splitn(2, '=');
        let k = iter.next().unwrap_or("");
        let v = iter.next().unwrap_or("");
        match k {
            "id" => daemon_id = percent_decode(v),
            "name" => name = percent_decode(v),
            "code" => code = percent_decode(v),
            "urls" => urls_b64 = v.to_owned(),
            _ => {}
        }
    }

    if daemon_id.trim().is_empty() || code.trim().is_empty() || urls_b64.trim().is_empty() {
        return Err("配对串缺少必要参数 (id / code / urls)".into());
    }

    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(urls_b64.trim())
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(urls_b64.trim()))
        .map_err(|e| format!("解码配对候选地址失败：{e}"))?;
    let urls: Vec<String> = serde_json::from_slice(&decoded)
        .map_err(|e| format!("解析配对候选地址列表失败：{e}"))?;
    let clean_urls: Vec<String> = urls
        .into_iter()
        .map(|u| u.trim().trim_end_matches('/').to_owned())
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        .collect();
    if clean_urls.is_empty() {
        return Err("配对串里没有有效的 HTTP/HTTPS 地址".into());
    }

    Ok(ParsedPairUri {
        daemon_id: daemon_id.trim().to_owned(),
        name: if name.trim().is_empty() {
            daemon_id.trim().to_owned()
        } else {
            name.trim().to_owned()
        },
        code: code.trim().to_owned(),
        urls: clean_urls,
    })
}

fn tier_rank(kind: &str) -> u8 {
    match kind {
        "loopback" => 0,
        "lan" => 1,
        "mesh" => 2,
        "public" => 3,
        _ => 4,
    }
}

pub fn infer_endpoint_kind(url: &str) -> (&'static str, &'static str) {
    let host = url
        .trim()
        .split("://")
        .nth(1)
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    if host == "127.0.0.1" || host == "localhost" || host == "::1" {
        return ("loopback", "本机");
    }
    if host.starts_with("10.123.45.") {
        return ("mesh", "MoraLink");
    }
    if host.starts_with("192.168.") || host.starts_with("10.") {
        return ("lan", "局域网");
    }
    if let Some(rest) = host.strip_prefix("172.") {
        if let Some(second) = rest.split('.').next().and_then(|s| s.parse::<u8>().ok()) {
            if (16..=31).contains(&second) {
                return ("lan", "局域网");
            }
        }
    }
    ("public", "公网")
}

pub async fn resolve_best_endpoint(
    endpoints: &[SavedEndpoint],
    last_working: Option<&str>,
) -> Result<ResolvedEndpoint, String> {
    if endpoints.is_empty() {
        return Err("该主机没有可用候选地址".into());
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1500))
        .build()
        .map_err(|e| format!("初始化探测客户端失败：{e}"))?;

    let futs = endpoints.iter().map(|ep| {
        let c = client.clone();
        let clean = ep.url.trim().trim_end_matches('/').to_owned();
        let kind = ep.kind.clone();
        async move {
            let start = Instant::now();
            let health_url = format!("{clean}/health");
            match c.get(&health_url).send().await {
                Ok(resp) if resp.status().is_success() => Some(ResolvedEndpoint {
                    url: clean,
                    kind,
                    latency_ms: start.elapsed().as_millis() as u64,
                }),
                _ => None,
            }
        }
    });

    let results = join_all(futs).await;
    let mut reachable: Vec<ResolvedEndpoint> = results.into_iter().flatten().collect();
    if reachable.is_empty() {
        let tried: Vec<&str> = endpoints.iter().map(|e| e.url.as_str()).collect();
        return Err(format!("无法连上任何候选地址：{}", tried.join(", ")));
    }

    reachable.sort_by_key(|r| {
        let same_last_bonus = if last_working == Some(r.url.as_str()) {
            0u8
        } else {
            1u8
        };
        (tier_rank(&r.kind), r.latency_ms, same_last_bonus)
    });
    Ok(reachable.into_iter().next().unwrap())
}

pub async fn fetch_daemon_info(base: &str) -> Result<DaemonInfoView, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))?;
    let clean = base.trim().trim_end_matches('/');
    let resp = client
        .get(format!("{clean}/api/daemon/info"))
        .send()
        .await
        .map_err(|e| format!("连接 {clean} 失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("查询 {clean}/api/daemon/info 返回 HTTP {}", resp.status()));
    }
    resp.json::<DaemonInfoView>()
        .await
        .map_err(|e| format!("解析 Daemon 信息失败：{e}"))
}

pub async fn pair_and_save_host(
    home: &Path,
    local_base: &str,
    input: &str,
    alias_override: Option<&str>,
) -> Result<SavedHost, String> {
    let trimmed = input.trim();
    let (saved, active_name) = if trimmed.starts_with(astmora_mesh::proto::MESH_PAIR_SCHEME) {
        let parsed =
            astmora_mesh::MeshPairUri::parse(trimmed).map_err(|e| format!("解析 Mesh 配对串失败：{e}"))?;
        crate::mesh_ctl::ensure_local_mesh_daemon(home, local_base).await?;
        crate::mesh_ctl::redeem_mesh_pair(local_base, trimmed).await?;
        let host_name = alias_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let n = parsed.name.trim();
                (!n.is_empty()).then_some(n)
            })
            .unwrap_or(&parsed.node_id)
            .to_owned();
        let host = SavedHost {
            id: host_name.clone(),
            daemon_id: parsed.node_id.clone(),
            name: host_name.clone(),
            endpoints: Vec::new(),
            device_id: None,
            device_token: None,
            moralink_asset_id: None,
            last_working_url: None,
            node_id: Some(parsed.node_id),
            hub_url: Some(parsed.hub_url),
            transport: Some("mesh".into()),
            last_path_kind: None,
            last_rtt_ms: None,
            updated_at: Utc::now().to_rfc3339(),
        };
        (host, host_name)
    } else if trimmed.starts_with("astmora://pair?") {
        let parsed = parse_pair_uri(trimmed)?;
        let candidates: Vec<SavedEndpoint> = parsed
            .urls
            .iter()
            .map(|u| {
                let (kind, label) = infer_endpoint_kind(u);
                SavedEndpoint {
                    url: u.clone(),
                    kind: kind.to_owned(),
                    label: label.to_owned(),
                }
            })
            .collect();
        let best = resolve_best_endpoint(&candidates, None).await?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))?;
        let device_name = crate::cli::host_label();
        let exch_resp = client
            .post(format!("{}/api/pair/exchange", best.url))
            .json(&serde_json::json!({
                "code": parsed.code,
                "device_name": device_name,
                "client_type": "cli",
                "os": std::env::consts::OS,
            }))
            .send()
            .await
            .map_err(|e| format!("交换配对码失败：{e}"))?;
        if !exch_resp.status().is_success() {
            let status = exch_resp.status();
            let text = exch_resp.text().await.unwrap_or_default();
            return Err(format!("配对失败（HTTP {status}）：{text}"));
        }
        let exch: PairExchangeResponse = exch_resp
            .json()
            .await
            .map_err(|e| format!("解析配对响应失败：{e}"))?;

        let info_opt = fetch_daemon_info(&best.url).await.ok();
        let endpoints: Vec<SavedEndpoint> = exch
            .endpoints
            .into_iter()
            .filter(|e| e.kind != "loopback")
            .map(|e| SavedEndpoint {
                url: e.url,
                kind: e.kind,
                label: e.label,
            })
            .collect();
        let endpoints = if endpoints.is_empty() {
            candidates
        } else {
            endpoints
        };
        let host_name = alias_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&exch.daemon_name)
            .to_owned();
        let host = SavedHost {
            id: host_name.clone(),
            daemon_id: exch.daemon_id,
            name: host_name.clone(),
            endpoints,
            device_id: Some(exch.device_id),
            device_token: Some(exch.device_token),
            moralink_asset_id: info_opt.and_then(|i| i.moralink_asset_id),
            last_working_url: Some(best.url),
            node_id: None,
            hub_url: None,
            transport: Some("direct_url".into()),
            last_path_kind: None,
            last_rtt_ms: None,
            updated_at: Utc::now().to_rfc3339(),
        };
        (host, host_name)
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let clean = trimmed.trim_end_matches('/').to_owned();
        let info = fetch_daemon_info(&clean).await.ok();
        let (kind, label) = infer_endpoint_kind(&clean);
        let host_name = alias_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| info.as_ref().map(|i| i.name.clone()))
            .unwrap_or_else(|| clean.clone());
        let daemon_id = info
            .as_ref()
            .map(|i| i.daemon_id.clone())
            .unwrap_or_else(|| host_name.clone());
        let mut endpoints: Vec<SavedEndpoint> = info
            .as_ref()
            .map(|i| {
                i.endpoints
                    .iter()
                    .filter(|e| e.kind != "loopback" || clean.contains("127.0.0.1") || clean.contains("localhost"))
                    .map(|e| SavedEndpoint {
                        url: e.url.clone(),
                        kind: e.kind.clone(),
                        label: e.label.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !endpoints.iter().any(|e| e.url == clean) {
            endpoints.insert(
                0,
                SavedEndpoint {
                    url: clean.clone(),
                    kind: kind.to_owned(),
                    label: label.to_owned(),
                },
            );
        }
        let host = SavedHost {
            id: host_name.clone(),
            daemon_id,
            name: host_name.clone(),
            endpoints,
            device_id: None,
            device_token: None,
            moralink_asset_id: info.and_then(|i| i.moralink_asset_id),
            last_working_url: Some(clean),
            node_id: None,
            hub_url: None,
            transport: Some("direct_url".into()),
            last_path_kind: None,
            last_rtt_ms: None,
            updated_at: Utc::now().to_rfc3339(),
        };
        (host, host_name)
    } else {
        return Err("请输入 astmora://mesh-pair?... 或 astmora://pair?... 配对串，或 http(s)://... 服务地址".into());
    };

    let mut store = load_host_store(home);
    store.hosts.retain(|h| {
        h.daemon_id != saved.daemon_id
            && !h.id.eq_ignore_ascii_case(&saved.id)
            && !(saved.node_id.is_some() && h.node_id == saved.node_id)
    });
    store.hosts.push(saved.clone());
    if store.active_host.is_none() || store.hosts.len() == 1 {
        store.active_host = Some(active_name);
    }
    save_host_store(home, &store)?;
    Ok(saved)
}

pub async fn refresh_host_endpoints(home: &Path, host_id: &str, working_url: &str) {
    let Ok(info) = fetch_daemon_info(working_url).await else {
        return;
    };
    let mut store = load_host_store(home);
    let Some(host) = store.hosts.iter_mut().find(|h| {
        h.id.eq_ignore_ascii_case(host_id) || h.daemon_id.eq_ignore_ascii_case(host_id)
    }) else {
        return;
    };
    let is_local_url = working_url.contains("127.0.0.1") || working_url.contains("localhost");
    let mut updated: Vec<SavedEndpoint> = info
        .endpoints
        .into_iter()
        .filter(|e| e.kind != "loopback" || is_local_url)
        .map(|e| SavedEndpoint {
            url: e.url,
            kind: e.kind,
            label: e.label,
        })
        .collect();
    if !updated.iter().any(|e| e.url == working_url) {
        let (kind, label) = infer_endpoint_kind(working_url);
        updated.push(SavedEndpoint {
            url: working_url.to_owned(),
            kind: kind.to_owned(),
            label: label.to_owned(),
        });
    }
    if !updated.is_empty() {
        host.endpoints = updated;
    }
    host.last_working_url = Some(working_url.to_owned());
    if info.moralink_asset_id.is_some() {
        host.moralink_asset_id = info.moralink_asset_id;
    }
    host.updated_at = Utc::now().to_rfc3339();
    let _ = save_host_store(home, &store);
}

pub fn record_mesh_ping(home: &Path, host_id: &str, path_kind: &str, rtt_ms: u64) {
    let mut store = load_host_store(home);
    let Some(host) = store.hosts.iter_mut().find(|h| {
        h.id.eq_ignore_ascii_case(host_id)
            || h.daemon_id.eq_ignore_ascii_case(host_id)
            || h.node_id
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(host_id))
    }) else {
        return;
    };
    host.last_path_kind = Some(path_kind.to_owned());
    host.last_rtt_ms = Some(rtt_ms);
    host.updated_at = Utc::now().to_rfc3339();
    let _ = save_host_store(home, &store);
}

pub async fn discover_moralink_daemons(local_base: &str) -> Result<Vec<DiscoveredDaemon>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1800))
        .build()
        .map_err(|e| format!("初始化探测客户端失败：{e}"))?;
    let clean_base = local_base.trim().trim_end_matches('/');
    let resp = client
        .get(format!("{clean_base}/api/devices"))
        .send()
        .await
        .map_err(|e| format!("无法查询本机设备列表 {clean_base}/api/devices：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("查询设备列表返回 HTTP {}", resp.status()));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析设备列表失败：{e}"))?;
    let devices = body
        .get("devices")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut targets: Vec<(String, String, Option<String>)> = Vec::new();
    for dev in devices {
        let online = dev.get("online").and_then(Value::as_bool).unwrap_or(false);
        let id = dev.get("id").and_then(Value::as_str).unwrap_or("");
        let kind = dev.get("kind").and_then(Value::as_str).unwrap_or("");
        if !online || !id.starts_with("ml:") || kind == "android" {
            continue;
        }
        let ip = dev
            .get("device_address")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if ip.is_empty() {
            continue;
        }
        let name = dev
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(ip)
            .to_owned();
        if !targets.iter().any(|(_, existing_ip, _)| existing_ip == ip) {
            targets.push((name, ip.to_owned(), Some(id.to_owned())));
        }
    }

    let probe_client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1200))
        .build()
        .map_err(|e| format!("初始化探测客户端失败：{e}"))?;

    let futs = targets.into_iter().map(|(fallback_name, ip, asset_id)| {
        let c = probe_client.clone();
        async move {
            let url = format!("http://{ip}:8000");
            let resp = c.get(format!("{url}/api/daemon/info")).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let info = resp.json::<DaemonInfoView>().await.ok()?;
            Some(DiscoveredDaemon {
                daemon_id: info.daemon_id,
                name: if info.name.is_empty() {
                    fallback_name
                } else {
                    info.name
                },
                ip,
                url,
                acp_agents: info.acp_agents,
                moralink_asset_id: info.moralink_asset_id.or(asset_id),
            })
        }
    });

    let mut found: Vec<DiscoveredDaemon> = join_all(futs).await.into_iter().flatten().collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_valid_pairing_uri_and_rejects_broken_ones() {
        let urls_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(r#"["http://192.168.1.110:8000","http://10.0.0.4:8000"]"#);
        let uri = format!(
            "astmora://pair?v=1&id=dm_abc123&name=home%20server&code=ABCD2345&urls={urls_b64}"
        );
        let parsed = parse_pair_uri(&uri).unwrap();
        assert_eq!(parsed.daemon_id, "dm_abc123");
        assert_eq!(parsed.name, "home server");
        assert_eq!(parsed.code, "ABCD2345");
        assert_eq!(
            parsed.urls,
            vec!["http://192.168.1.110:8000", "http://10.0.0.4:8000"]
        );

        assert!(parse_pair_uri("https://example.com").is_err());
        assert!(parse_pair_uri("astmora://pair?id=dm_1").is_err());
    }

    #[tokio::test]
    async fn resolve_best_endpoint_skips_unreachable_and_prefers_fastest_tier() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                        .await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        // Closed ephemeral port to simulate unreachable LAN route
        let dead_probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_port = dead_probe.local_addr().unwrap().port();
        drop(dead_probe);

        let endpoints = vec![
            SavedEndpoint {
                url: format!("http://127.0.0.1:{dead_port}"),
                kind: "lan".into(),
                label: "局域网".into(),
            },
            SavedEndpoint {
                url: format!("http://127.0.0.1:{}", addr.port()),
                kind: "mesh".into(),
                label: "MoraLink".into(),
            },
        ];

        let resolved = resolve_best_endpoint(&endpoints, None).await.unwrap();
        assert_eq!(resolved.url, format!("http://127.0.0.1:{}", addr.port()));
        assert_eq!(resolved.kind, "mesh");

        task.abort();
    }

    #[test]
    fn saved_host_preserves_mesh_fields_and_matches_by_node_id() {
        let dir = tempfile::tempdir().unwrap();
        let node_id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let store = HostStore {
            active_host: Some("studio-mac".into()),
            hosts: vec![SavedHost {
                id: "studio-mac".into(),
                daemon_id: node_id.into(),
                name: "Studio Mac".into(),
                endpoints: vec![],
                device_id: None,
                device_token: None,
                moralink_asset_id: None,
                last_working_url: None,
                node_id: Some(node_id.into()),
                hub_url: Some("https://hub.example.com".into()),
                transport: Some("mesh".into()),
                last_path_kind: Some("direct".into()),
                last_rtt_ms: Some(12),
                updated_at: Utc::now().to_rfc3339(),
            }],
        };
        save_host_store(dir.path(), &store).unwrap();
        let loaded = load_host_store(dir.path());
        assert_eq!(loaded.hosts.len(), 1);
        assert!(loaded.hosts[0].is_mesh());
        assert_eq!(loaded.hosts[0].last_rtt_ms, Some(12));
        assert!(find_host(&loaded, node_id).is_some());
        assert!(find_host(&loaded, "01234567").is_some());
    }
}
