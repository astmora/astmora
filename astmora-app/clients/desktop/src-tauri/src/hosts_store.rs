use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedEndpoint {
    pub url: String,
    pub kind: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedHost {
    pub id: String,
    pub daemon_id: String,
    pub name: String,
    #[serde(default)]
    pub endpoints: Vec<SharedEndpoint>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_token: Option<String>,
    #[serde(default)]
    pub last_working_url: Option<String>,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub hub_url: Option<String>,
    #[serde(default)]
    pub transport: Option<String>,
    #[serde(default)]
    pub last_path_kind: Option<String>,
    #[serde(default)]
    pub last_rtt_ms: Option<u32>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedHostStore {
    #[serde(default)]
    pub active_host: Option<String>,
    #[serde(default)]
    pub hosts: Vec<SharedHost>,
}

pub fn resolve_astmora_home() -> PathBuf {
    if let Ok(env_home) = std::env::var("ASTMORA_HOME") {
        let trimmed = env_home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(user_dirs) = directories::UserDirs::new() {
        return user_dirs.home_dir().join(".astmora");
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        return PathBuf::from(home).join(".astmora");
    }
    PathBuf::from(".astmora")
}

pub fn hosts_file_path(home: &Path) -> PathBuf {
    home.join("hosts.json")
}

pub fn load_store_at(home: &Path) -> SharedHostStore {
    let path = hosts_file_path(home);
    let Ok(raw) = fs::read_to_string(path) else {
        return SharedHostStore::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_store_at(home: &Path, store: &SharedHostStore) -> Result<(), String> {
    fs::create_dir_all(home)
        .map_err(|e| format!("创建配置目录 {} 失败：{e}", home.display()))?;
    let body =
        serde_json::to_string_pretty(store).map_err(|e| format!("序列化主机清单失败：{e}"))?;
    let final_path = hosts_file_path(home);
    let tmp_path = home.join(format!(".hosts.{}.tmp", Uuid::new_v4().simple()));
    if fs::write(&tmp_path, &body).is_ok() {
        if fs::rename(&tmp_path, &final_path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp_path);
    }
    fs::write(&final_path, body).map_err(|e| format!("保存主机清单失败：{e}"))
}

pub fn upsert_host_at(home: &Path, mut host: SharedHost) -> Result<SharedHostStore, String> {
    if host.daemon_id.trim().is_empty() && host.id.trim().is_empty() {
        return Err("主机缺少 daemon_id 或 id".into());
    }
    if host.id.trim().is_empty() {
        host.id = host.daemon_id.clone();
    }
    if host.daemon_id.trim().is_empty() {
        host.daemon_id = host.id.clone();
    }
    // Prune stale ephemeral Mesh loopback endpoints so `hosts.json` keeps only the current tunnel URL.
    if host.transport.as_deref() == Some("mesh") {
        let current_loopback = host
            .last_working_url
            .as_deref()
            .map(|u| u.trim().trim_end_matches('/'))
            .filter(|u| {
                u.starts_with("http://127.0.0.1:")
                    || u.starts_with("http://localhost:")
                    || u.starts_with("http://[::1]:")
            })
            .map(str::to_owned);
        if let Some(live_url) = current_loopback {
            host.endpoints.retain(|ep| {
                let is_lb = ep.kind.eq_ignore_ascii_case("loopback")
                    || ep.url.starts_with("http://127.0.0.1:")
                    || ep.url.starts_with("http://localhost:")
                    || ep.url.starts_with("http://[::1]:");
                !is_lb
            });
            if host.endpoints.is_empty() {
                host.endpoints.push(SharedEndpoint {
                    url: live_url.clone(),
                    kind: "loopback".to_owned(),
                    label: live_url,
                });
            }
        }
    }
    let mut store = load_store_at(home);
    if let Some(existing) = store.hosts.iter_mut().find(|h| {
        (!host.daemon_id.is_empty() && h.daemon_id.eq_ignore_ascii_case(&host.daemon_id))
            || (!host.id.is_empty() && h.id.eq_ignore_ascii_case(&host.id))
            || (host.node_id.as_deref().is_some_and(|n| {
                !n.is_empty()
                    && h.node_id
                        .as_deref()
                        .is_some_and(|en| en.eq_ignore_ascii_case(n))
            }))
    }) {
        if host
            .device_token
            .as_deref()
            .is_none_or(|t| t.trim().is_empty())
        {
            host.device_token = existing.device_token.clone();
        }
        if host.device_id.as_deref().is_none_or(|t| t.trim().is_empty()) {
            host.device_id = existing.device_id.clone();
        }
        if host.node_id.as_deref().is_none_or(|t| t.trim().is_empty()) {
            host.node_id = existing.node_id.clone();
        }
        if host.hub_url.as_deref().is_none_or(|t| t.trim().is_empty()) {
            host.hub_url = existing.hub_url.clone();
        }
        if host.transport.as_deref().is_none_or(|t| t.trim().is_empty()) {
            host.transport = existing.transport.clone();
        }
        if host
            .last_path_kind
            .as_deref()
            .is_none_or(|t| t.trim().is_empty())
        {
            host.last_path_kind = existing.last_path_kind.clone();
        }
        if host.last_rtt_ms.is_none() {
            host.last_rtt_ms = existing.last_rtt_ms;
        }
        *existing = host;
    } else {
        store.hosts.insert(0, host);
    }
    save_store_at(home, &store)?;
    Ok(store)
}

pub fn remove_host_at(home: &Path, id: &str) -> Result<SharedHostStore, String> {
    let needle = id.trim();
    if needle.is_empty() {
        return Ok(load_store_at(home));
    }
    let mut store = load_store_at(home);
    let mut removed_keys: Vec<String> = Vec::new();
    store.hosts.retain(|h| {
        let matched = h.id.eq_ignore_ascii_case(needle)
            || h.daemon_id.eq_ignore_ascii_case(needle)
            || h.node_id
                .as_deref()
                .is_some_and(|n| !n.is_empty() && n.eq_ignore_ascii_case(needle));
        if matched {
            removed_keys.push(h.id.clone());
            removed_keys.push(h.daemon_id.clone());
            removed_keys.push(h.name.clone());
            if let Some(nid) = h.node_id.clone() {
                removed_keys.push(nid);
            }
        }
        !matched
    });
    if let Some(active) = store.active_host.as_deref() {
        if removed_keys
            .iter()
            .any(|k| !k.is_empty() && k.eq_ignore_ascii_case(active))
        {
            store.active_host = None;
        }
    }
    save_store_at(home, &store)?;
    Ok(store)
}

pub fn set_active_host_at(
    home: &Path,
    active_host: Option<String>,
) -> Result<SharedHostStore, String> {
    let mut store = load_store_at(home);
    store.active_host = active_host
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    save_store_at(home, &store)?;
    Ok(store)
}

#[tauri::command]
pub fn list_shared_hosts() -> Result<SharedHostStore, String> {
    Ok(load_store_at(&resolve_astmora_home()))
}

#[tauri::command]
pub fn upsert_shared_host(host: SharedHost) -> Result<SharedHostStore, String> {
    upsert_host_at(&resolve_astmora_home(), host)
}

#[tauri::command]
pub fn remove_shared_host(id: String) -> Result<SharedHostStore, String> {
    remove_host_at(&resolve_astmora_home(), &id)
}

#[tauri::command]
pub fn set_active_shared_host(active_host: Option<String>) -> Result<SharedHostStore, String> {
    set_active_host_at(&resolve_astmora_home(), active_host)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_host(id: &str, name: &str, token: Option<&str>) -> SharedHost {
        SharedHost {
            id: id.into(),
            daemon_id: id.into(),
            name: name.into(),
            endpoints: vec![SharedEndpoint {
                url: "http://192.168.1.50:8000".into(),
                kind: "lan".into(),
                label: "局域网".into(),
            }],
            device_id: Some("dev_1".into()),
            device_token: token.map(str::to_owned),
            last_working_url: Some("http://192.168.1.50:8000".into()),
            node_id: None,
            hub_url: None,
            transport: None,
            last_path_kind: None,
            last_rtt_ms: None,
            updated_at: "2026-11-29T00:00:00Z".into(),
        }
    }

    #[test]
    fn shared_hosts_store_preserves_mesh_fields() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut host = sample_host("mesh_node_1", "studio-mac", None);
        host.node_id = Some("node_pk_abc".into());
        host.hub_url = Some("https://hub.example.com".into());
        host.transport = Some("mesh".into());
        host.last_path_kind = Some("direct".into());
        host.last_rtt_ms = Some(14);
        upsert_host_at(home, host).unwrap();

        let mut update = sample_host("mesh_node_1", "studio-mac-v2", None);
        update.endpoints = vec![];
        update.last_working_url = None;
        let store = upsert_host_at(home, update).unwrap();
        assert_eq!(store.hosts.len(), 1);
        let stored = &store.hosts[0];
        assert_eq!(stored.node_id.as_deref(), Some("node_pk_abc"));
        assert_eq!(
            stored.hub_url.as_deref(),
            Some("https://hub.example.com")
        );
        assert_eq!(stored.transport.as_deref(), Some("mesh"));
        assert_eq!(stored.last_path_kind.as_deref(), Some("direct"));
        assert_eq!(stored.last_rtt_ms, Some(14));
    }

    #[test]
    fn shared_hosts_store_reads_cli_format_upserts_activates_and_removes() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();

        // Seed CLI-compatible hosts.json directly
        let seed = r#"{
  "active_host": "dm_cli",
  "hosts": [
    {
      "id": "cli-box",
      "daemon_id": "dm_cli",
      "name": "cli-box",
      "endpoints": [{"url": "http://10.0.0.2:8000", "kind": "lan", "label": "局域网"}],
      "device_token": "tok_cli",
      "last_working_url": "http://10.0.0.2:8000",
      "updated_at": "2026-11-29T00:00:00Z"
    }
  ]
}"#;
        fs::write(hosts_file_path(home), seed).unwrap();
        let loaded = load_store_at(home);
        assert_eq!(loaded.active_host.as_deref(), Some("dm_cli"));
        assert_eq!(loaded.hosts.len(), 1);
        assert_eq!(loaded.hosts[0].device_token.as_deref(), Some("tok_cli"));

        // Upsert new host + re-upsert deduplicating and preserving token when omitted
        upsert_host_at(home, sample_host("dm_win", "win-pc", Some("tok_win"))).unwrap();
        let after_update = upsert_host_at(home, sample_host("dm_win", "win-pc-renamed", None)).unwrap();
        assert_eq!(after_update.hosts.len(), 2);
        let win = after_update.hosts.iter().find(|h| h.daemon_id == "dm_win").unwrap();
        assert_eq!(win.name, "win-pc-renamed");
        assert_eq!(win.device_token.as_deref(), Some("tok_win"));

        // Activate and remove cleans active_host
        let active = set_active_host_at(home, Some("dm_win".into())).unwrap();
        assert_eq!(active.active_host.as_deref(), Some("dm_win"));
        let after_rm = remove_host_at(home, "dm_win").unwrap();
        assert_eq!(after_rm.hosts.len(), 1);
        assert_eq!(after_rm.active_host, None);
    }

    #[test]
    fn upsert_prunes_stale_mesh_loopback_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut host = sample_host("mesh_home", "home-server", None);
        host.node_id = Some("node_home_1".into());
        host.transport = Some("mesh".into());
        host.last_working_url = Some("http://127.0.0.1:56447".into());
        host.endpoints = vec![
            SharedEndpoint {
                url: "http://127.0.0.1:49888".into(),
                kind: "loopback".into(),
                label: "http://127.0.0.1:49888".into(),
            },
            SharedEndpoint {
                url: "http://127.0.0.1:52503".into(),
                kind: "loopback".into(),
                label: "http://127.0.0.1:52503".into(),
            },
            SharedEndpoint {
                url: "http://127.0.0.1:56447".into(),
                kind: "loopback".into(),
                label: "http://127.0.0.1:56447".into(),
            },
        ];
        let store = upsert_host_at(home, host).unwrap();
        let stored = &store.hosts[0];
        assert_eq!(stored.endpoints.len(), 1);
        assert_eq!(stored.endpoints[0].url, "http://127.0.0.1:56447");
    }
}
