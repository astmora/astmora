//! Opt-in per-record compute sharing.
//!
//! Machine A creates one or more compute-share records, each with its own
//! name, enabled state, selected API channels & ACP engines, and pairing key.
//! External devices that redeem a record's key bind to that record via an
//! authenticated Mesh claim handshake and can only invoke the channels & ACP
//! engines enabled on their bound record(s): no disk, no shell, no API key.
//! Toggling a record off immediately blocks its bound peers without needing to
//! re-pair when turned back on.

use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
    time::Duration,
};

use astmora_mesh::{
    proto::{NodeSummary, PeerRelation},
    SCOPE_COMPUTE, SCOPE_WORKBENCH,
};
use axum::{
    body::Body,
    extract::{Extension, Path, Request, State},
    http::{header::CONTENT_TYPE, HeaderValue, StatusCode},
    response::Response,
    Json,
};
use chrono::{DateTime, Utc};
use futures::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    config::ConfigStore,
    daemon::DaemonManager,
    http::{ApiError, AppState},
    llm::{ModelRoute, Protocol, Vendor},
    mesh::{
        is_authorized_compute_share_peer, is_local_or_trusted_web_request, is_true_local_request,
        MeshManager, MeshPeerContext,
    },
};

const PUBLICATION_KEY: &str = "__astmora.compute_share";
const PENDING_CLAIMS_KEY: &str = "__astmora.compute_share_claims";
const SHARE_CLAIM_HEADER: &str = "x-astmora-share-claim";
const SHARE_CLAIMED_HEADER: &str = "x-astmora-share-claimed";
const LEGACY_RECORD_ID: &str = "cs_legacy";
const CATALOG_TTL: Duration = Duration::from_secs(60);
const CATALOG_LIST_NODES_TIMEOUT: Duration = Duration::from_secs(3);
const CATALOG_TUNNEL_TIMEOUT: Duration = Duration::from_secs(4);
const CATALOG_HTTP_TIMEOUT: Duration = Duration::from_secs(4);
const CATALOG_PEER_TOTAL_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_OPEN_IDS: usize = 64;
const MAX_SHARE_RECORDS: usize = 64;
const MAX_RECORD_NAME_CHARS: usize = 80;
const MAX_FORWARD_BODY: usize = 16 * 1024 * 1024;
const KEY_TTL_SECS: u64 = 3600;
const INVITE_CREATE_TIMEOUT: Duration = Duration::from_secs(10);

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComputePublication {
    #[serde(default)]
    pub provider_ids: Vec<String>,
    #[serde(default)]
    pub acp_ids: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComputeShareBoundPeer {
    pub node_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub bound_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComputeShareRecord {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub provider_ids: Vec<String>,
    #[serde(default)]
    pub acp_ids: Vec<String>,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub key_code: String,
    #[serde(default)]
    pub key_expires_at: String,
    #[serde(default)]
    pub claim_token: String,
    #[serde(default)]
    pub bound_peers: Vec<ComputeShareBoundPeer>,
    #[serde(default)]
    pub legacy_fallback: bool,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComputeShareStore {
    #[serde(default)]
    pub records: Vec<ComputeShareRecord>,
    /// Legacy fields retained for transparent migration from the single-policy format.
    #[serde(default)]
    pub provider_ids: Vec<String>,
    #[serde(default)]
    pub acp_ids: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PendingShareClaims {
    #[serde(default)]
    by_owner: HashMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CatalogModel {
    upstream_model: String,
    #[serde(default)]
    context_tokens: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CatalogProvider {
    id: String,
    #[serde(default)]
    vendor: String,
    protocol: String,
    models: Vec<CatalogModel>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CatalogAgent {
    id: String,
    name: String,
    available: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CatalogPeer {
    node_id: String,
    name: String,
    #[serde(default)]
    os: String,
    online: bool,
    compute_only: bool,
    providers: Vec<CatalogProvider>,
    acp_agents: Vec<CatalogAgent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareModelRef {
    pub node_id: String,
    pub provider_id: String,
    pub upstream_model: String,
}

pub fn load_store(store: &ConfigStore) -> ComputeShareStore {
    let mut loaded = store
        .load_internal_json::<ComputeShareStore>(PUBLICATION_KEY)
        .ok()
        .flatten()
        .unwrap_or_default();
    if loaded.records.is_empty() && (!loaded.provider_ids.is_empty() || !loaded.acp_ids.is_empty())
    {
        let ts = if loaded.updated_at.trim().is_empty() {
            Utc::now().to_rfc3339()
        } else {
            loaded.updated_at.clone()
        };
        loaded.records.push(ComputeShareRecord {
            id: LEGACY_RECORD_ID.to_owned(),
            name: "默认分享".to_owned(),
            enabled: true,
            provider_ids: loaded.provider_ids.clone(),
            acp_ids: loaded.acp_ids.clone(),
            key: String::new(),
            key_code: String::new(),
            key_expires_at: String::new(),
            claim_token: String::new(),
            bound_peers: Vec::new(),
            legacy_fallback: true,
            created_at: ts.clone(),
            updated_at: ts,
        });
    }
    loaded
}

pub fn save_store(store: &ConfigStore, data: &ComputeShareStore) -> Result<(), String> {
    let mut normalized = data.clone();
    let (union_providers, union_acps) = union_enabled_records(&normalized.records);
    normalized.provider_ids = union_providers;
    normalized.acp_ids = union_acps;
    normalized.updated_at = Utc::now().to_rfc3339();
    store
        .save_internal_json(
            PUBLICATION_KEY,
            "Per-record compute sharing policies and keys",
            &normalized,
        )
        .map_err(|e| e.to_string())
}

fn union_enabled_records(records: &[ComputeShareRecord]) -> (Vec<String>, Vec<String>) {
    let mut providers = Vec::new();
    let mut acps = Vec::new();
    for rec in records.iter().filter(|r| r.enabled) {
        for pid in &rec.provider_ids {
            if !providers.iter().any(|existing| existing == pid) {
                providers.push(pid.clone());
            }
        }
        for aid in &rec.acp_ids {
            if !acps.iter().any(|existing| existing == aid) {
                acps.push(aid.clone());
            }
        }
    }
    (providers, acps)
}

pub fn load_publication(store: &ConfigStore) -> ComputePublication {
    let loaded = load_store(store);
    let (provider_ids, acp_ids) = union_enabled_records(&loaded.records);
    ComputePublication {
        provider_ids,
        acp_ids,
        updated_at: loaded.updated_at,
    }
}

pub fn save_publication(store: &ConfigStore, publication: &ComputePublication) -> Result<(), String> {
    let mut current = load_store(store);
    let now = Utc::now().to_rfc3339();
    let enabled = !publication.provider_ids.is_empty() || !publication.acp_ids.is_empty();
    if let Some(existing) = current
        .records
        .iter_mut()
        .find(|r| r.id == LEGACY_RECORD_ID || r.legacy_fallback)
    {
        existing.provider_ids = publication.provider_ids.clone();
        existing.acp_ids = publication.acp_ids.clone();
        existing.enabled = enabled;
        existing.updated_at = now;
    } else if enabled {
        current.records.push(ComputeShareRecord {
            id: LEGACY_RECORD_ID.to_owned(),
            name: "默认分享".to_owned(),
            enabled: true,
            provider_ids: publication.provider_ids.clone(),
            acp_ids: publication.acp_ids.clone(),
            key: String::new(),
            key_code: String::new(),
            key_expires_at: String::new(),
            claim_token: String::new(),
            bound_peers: Vec::new(),
            legacy_fallback: true,
            created_at: now.clone(),
            updated_at: now,
        });
    }
    save_store(store, &current)
}

fn load_pending_claims(store: &ConfigStore) -> PendingShareClaims {
    store
        .load_internal_json::<PendingShareClaims>(PENDING_CLAIMS_KEY)
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn save_pending_claims(store: &ConfigStore, claims: &PendingShareClaims) {
    let _ = store.save_internal_json(
        PENDING_CLAIMS_KEY,
        "Pending compute share claim tokens awaiting peer acknowledgement",
        claims,
    );
}

fn store_pending_claim(store: &ConfigStore, owner_node_id: &str, token: &str) {
    let owner = owner_node_id.trim();
    let tok = token.trim();
    if owner.is_empty() || tok.is_empty() {
        return;
    }
    let mut claims = load_pending_claims(store);
    claims.by_owner.insert(owner.to_owned(), tok.to_owned());
    save_pending_claims(store, &claims);
}

fn clear_pending_claim(store: &ConfigStore, owner_node_id: &str) {
    let owner = owner_node_id.trim();
    if owner.is_empty() {
        return;
    }
    let mut claims = load_pending_claims(store);
    if claims.by_owner.remove(owner).is_some() {
        save_pending_claims(store, &claims);
    }
}

fn pending_claim_for_owner(store: &ConfigStore, owner_node_id: &str) -> Option<String> {
    let owner = owner_node_id.trim();
    if owner.is_empty() {
        return None;
    }
    load_pending_claims(store).by_owner.get(owner).cloned()
}

pub fn normalize_ids(raw: &[String]) -> Result<Vec<String>, String> {
    if raw.len() > MAX_OPEN_IDS {
        return Err(format!("一次最多开放 {MAX_OPEN_IDS} 项"));
    }
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > 128
            || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(format!("非法 id：{trimmed}"));
        }
        if !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

pub fn normalize_record_name(
    raw: Option<&str>,
    existing: &[ComputeShareRecord],
) -> Result<String, String> {
    let trimmed = raw.unwrap_or("").trim();
    if !trimmed.is_empty() {
        if trimmed.chars().count() > MAX_RECORD_NAME_CHARS {
            return Err(format!("分享名称不能超过 {MAX_RECORD_NAME_CHARS} 个字符"));
        }
        if trimmed.chars().any(|c| c.is_control()) {
            return Err("分享名称不能包含控制字符".to_owned());
        }
        return Ok(trimmed.to_owned());
    }
    let mut n = existing.len() + 1;
    loop {
        let candidate = format!("算力分享 #{n}");
        if !existing.iter().any(|r| r.name == candidate) {
            return Ok(candidate);
        }
        n += 1;
    }
}

pub fn append_share_param(pair_uri: &str, claim_token: &str) -> String {
    let sep = if pair_uri.contains('?') { '&' } else { '?' };
    format!("{pair_uri}{sep}share={}", encode_part(claim_token))
}

pub fn extract_share_claim_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let (_, query) = trimmed.split_once('?')?;
    for pair in query.split('&') {
        let mut it = pair.splitn(2, '=');
        let key = it.next().unwrap_or("");
        if key != "share" {
            continue;
        }
        let val_raw = it.next().unwrap_or("");
        let decoded = decode_part(val_raw).ok()?;
        let clean = decoded.trim();
        if clean.is_empty()
            || clean.len() > 128
            || !clean
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return None;
        }
        return Some(clean.to_owned());
    }
    None
}

fn new_record_id() -> String {
    format!("cs_{}", &Uuid::new_v4().simple().to_string()[..12])
}

fn new_claim_token() -> String {
    format!(
        "cst_{}{}",
        Uuid::new_v4().simple(),
        &Uuid::new_v4().simple().to_string()[..16]
    )
}

pub fn is_key_expired(expires_at: &str) -> bool {
    let trimmed = expires_at.trim();
    if trimmed.is_empty() {
        return false;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .map(|dt| dt.with_timezone(&Utc) <= Utc::now())
        .unwrap_or(false)
}

pub fn is_compute_only(peer: &MeshPeerContext) -> bool {
    !peer.is_trusted_mesh()
        && !peer.scopes.iter().any(|s| s == SCOPE_WORKBENCH)
        && peer.scopes.iter().any(|s| s == SCOPE_COMPUTE)
}

/// Bind an authenticated remote peer to the share record identified by `claim_token`.
pub fn bind_peer_by_claim(
    store: &ConfigStore,
    claim_token: &str,
    peer_node_id: &str,
    peer_name: Option<&str>,
) -> Option<(String, bool)> {
    let token = claim_token.trim();
    let node_id = peer_node_id.trim();
    if token.is_empty() || node_id.is_empty() {
        return None;
    }
    let mut data = load_store(store);
    let rec = data
        .records
        .iter_mut()
        .find(|r| !r.claim_token.is_empty() && r.claim_token == token)?;
    let now = Utc::now().to_rfc3339();
    let display_name = peer_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| short_node_label(node_id));
    if let Some(existing) = rec.bound_peers.iter_mut().find(|p| p.node_id == node_id) {
        if !display_name.is_empty() {
            existing.name = display_name;
        }
    } else {
        rec.bound_peers.push(ComputeShareBoundPeer {
            node_id: node_id.to_owned(),
            name: display_name,
            bound_at: now.clone(),
        });
    }
    rec.updated_at = now;
    let out = (rec.id.clone(), rec.enabled);
    let _ = save_store(store, &data);
    Some(out)
}

fn short_node_label(node_id: &str) -> String {
    let prefix = &node_id[..node_id.len().min(10)];
    format!("设备 {prefix}")
}

/// Resolve the permitted `(provider_ids, acp_ids)` for a given authenticated peer.
///
/// - Same-account & `workbench` peers get the union of all enabled share records.
/// - External `compute`-only peers are strictly scoped to the enabled share record(s)
///   bound to their `remote_node_id`.
/// - Backward compatibility for older clients that redeemed a key without sending a
///   claim token: matches an active `legacy_fallback` record, or auto-binds when there
///   is exactly one enabled, unredeemed, non-expired record waiting for a peer.
pub fn allowed_for_peer(store: &ConfigStore, peer: &MeshPeerContext) -> (Vec<String>, Vec<String>) {
    let mut data = load_store(store);
    if !is_compute_only(peer) {
        return union_enabled_records(&data.records);
    }

    let node_id = peer.remote_node_id.trim();
    if node_id.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let bound_indices: Vec<usize> = data
        .records
        .iter()
        .enumerate()
        .filter(|(_, r)| r.bound_peers.iter().any(|p| p.node_id == node_id))
        .map(|(i, _)| i)
        .collect();

    if !bound_indices.is_empty() {
        let bound_records: Vec<ComputeShareRecord> = bound_indices
            .into_iter()
            .map(|i| data.records[i].clone())
            .collect();
        return union_enabled_records(&bound_records);
    }

    // Legacy migrated publication fallback (for peers paired before per-record shares existed).
    let legacy_records: Vec<ComputeShareRecord> = data
        .records
        .iter()
        .filter(|r| r.legacy_fallback)
        .cloned()
        .collect();
    if !legacy_records.is_empty() {
        return union_enabled_records(&legacy_records);
    }

    // Compatibility with older consumer binaries that redeem an invite code without sending
    // `claim_token`: if exactly one enabled record has an active, unredeemed key, bind it.
    let pending_indices: Vec<usize> = data
        .records
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            r.enabled
                && r.bound_peers.is_empty()
                && !r.key.is_empty()
                && !is_key_expired(&r.key_expires_at)
        })
        .map(|(i, _)| i)
        .collect();
    if pending_indices.len() == 1 {
        let idx = pending_indices[0];
        let now = Utc::now().to_rfc3339();
        data.records[idx].bound_peers.push(ComputeShareBoundPeer {
            node_id: node_id.to_owned(),
            name: short_node_label(node_id),
            bound_at: now.clone(),
        });
        data.records[idx].updated_at = now;
        let _ = save_store(store, &data);
        return (
            data.records[idx].provider_ids.clone(),
            data.records[idx].acp_ids.clone(),
        );
    }

    (Vec::new(), Vec::new())
}

pub fn acp_is_open(store: &ConfigStore, agent_id: &str) -> bool {
    let id = agent_id.trim();
    !id.is_empty() && load_publication(store).acp_ids.iter().any(|item| item == id)
}

pub fn acp_is_open_for_peer(store: &ConfigStore, peer: &MeshPeerContext, agent_id: &str) -> bool {
    let id = agent_id.trim();
    if id.is_empty() {
        return false;
    }
    let (_, acps) = allowed_for_peer(store, peer);
    acps.iter().any(|item| item == id)
}

pub fn provider_is_open(store: &ConfigStore, provider_id: &str) -> bool {
    let id = provider_id.trim();
    !id.is_empty()
        && load_publication(store)
            .provider_ids
            .iter()
            .any(|item| item == id)
}

pub fn provider_is_open_for_peer(
    store: &ConfigStore,
    peer: &MeshPeerContext,
    provider_id: &str,
) -> bool {
    let id = provider_id.trim();
    if id.is_empty() {
        return false;
    }
    let (providers, _) = allowed_for_peer(store, peer);
    providers.iter().any(|item| item == id)
}

pub fn share_model_id(node_id: &str, provider_id: &str, upstream_model: &str) -> String {
    format!(
        "share~{}~{}~{}",
        encode_part(node_id),
        encode_part(provider_id),
        encode_part(upstream_model)
    )
}

pub fn parse_share_model_id(raw: &str) -> Option<ShareModelRef> {
    let mut parts = raw.trim().split('~');
    if parts.next()? != "share" {
        return None;
    }
    let node_id = decode_part(parts.next()?).ok()?;
    let provider_id = decode_part(parts.next()?).ok()?;
    let upstream_model = decode_part(parts.next()?).ok()?;
    if parts.next().is_some()
        || node_id.is_empty()
        || provider_id.is_empty()
        || upstream_model.is_empty()
    {
        return None;
    }
    Some(ShareModelRef {
        node_id,
        provider_id,
        upstream_model,
    })
}

pub fn path_segment(raw: &str) -> String {
    encode_part(raw)
}

pub fn allowed_forward_path(rest: &str) -> Option<&'static str> {
    match rest.trim().trim_matches('/') {
        "v1/chat/completions" => Some("/v1/chat/completions"),
        "v1/responses" => Some("/v1/responses"),
        "v1/messages" => Some("/v1/messages"),
        _ => None,
    }
}

pub fn upstream_url(base: &str, path: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    let last_segment = base.rsplit('/').next().unwrap_or("");
    let ends_with_version = last_segment.starts_with('v')
        && last_segment.len() >= 2
        && last_segment[1..].chars().all(|c| c.is_ascii_digit());
    if ends_with_version && path.starts_with("/v1/") {
        format!("{base}{}", &path[3..])
    } else {
        format!("{base}{path}")
    }
}

fn encode_part(raw: &str) -> String {
    let mut out = String::new();
    for b in raw.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(*b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn decode_part(raw: &str) -> Result<String, ()> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(());
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn hex_val(b: u8) -> Result<u8, ()> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(()),
    }
}

fn proxy_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(20))
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn local_only(req: &Request) -> Result<(), ApiError> {
    if is_local_or_trusted_web_request(req.extensions()) {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信同源/已认证 Web 会话管理算力分享",
        ))
    }
}

fn peer_or_forbid(req: &Request) -> Result<MeshPeerContext, ApiError> {
    is_authorized_compute_share_peer(req.extensions()).ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许同账号设备或持有算力分享授权的设备读取",
        )
    })
}

async fn opened_catalog_for_peer(state: &AppState, peer: &MeshPeerContext) -> Value {
    let (allowed_providers, allowed_acps) = allowed_for_peer(&state.config, peer);
    let models = state.llm.api().catalog_models_nonblocking(false).await;
    let providers = state.llm.api().local_providers();
    let mut provider_views = Vec::new();
    for provider in providers {
        if !allowed_providers.iter().any(|id| id == &provider.id) || !provider.enabled {
            continue;
        }
        let models: Vec<Value> = models
            .iter()
            .filter(|model| model.enabled && model.provider_id == provider.id)
            .map(|model| {
                let upstream = if model.upstream_model.trim().is_empty() {
                    model.id.clone()
                } else {
                    model.upstream_model.clone()
                };
                json!({
                    "upstream_model": upstream,
                    "context_tokens": model.context_tokens,
                })
            })
            .collect();
        if models.is_empty() {
            continue;
        }
        provider_views.push(json!({
            "id": provider.id,
            "vendor": provider.vendor,
            "protocol": provider.default_protocol.as_str(),
            "models": models,
        }));
    }
    let acp_agents: Vec<Value> = state
        .llm
        .acp()
        .list_agents()
        .into_iter()
        .filter(|agent| allowed_acps.iter().any(|id| id == &agent.id))
        .map(|agent| {
            json!({
                "id": agent.id,
                "name": agent.name,
                "available": agent.available,
            })
        })
        .collect();
    json!({
        "name": state.workspace_root.file_name().and_then(|s| s.to_str()).unwrap_or("Astmora"),
        "providers": provider_views,
        "acp_agents": acp_agents,
    })
}

fn query_wants_refresh(query: Option<&str>) -> bool {
    let Some(q) = query else {
        return false;
    };
    q.split('&').any(|pair| {
        let mut it = pair.splitn(2, '=');
        matches!(it.next(), Some("refresh"))
            && matches!(
                it.next().map(|v| v.trim().to_ascii_lowercase()).as_deref(),
                Some("1" | "true" | "yes")
            )
    })
}

fn record_to_json(rec: &ComputeShareRecord, mesh_nodes: &HashMap<String, NodeSummary>) -> Value {
    let bound_peers: Vec<Value> = rec
        .bound_peers
        .iter()
        .map(|bp| {
            let live = mesh_nodes.get(&bp.node_id);
            let name = live
                .map(|n| n.name.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if bp.name.trim().is_empty() {
                        short_node_label(&bp.node_id)
                    } else {
                        bp.name.clone()
                    }
                });
            json!({
                "node_id": bp.node_id,
                "name": name,
                "online": live.map(|n| n.online).unwrap_or(false),
                "bound_at": bp.bound_at,
            })
        })
        .collect();
    json!({
        "id": rec.id,
        "name": rec.name,
        "enabled": rec.enabled,
        "provider_ids": rec.provider_ids,
        "acp_ids": rec.acp_ids,
        "key": rec.key,
        "key_code": rec.key_code,
        "key_expires_at": rec.key_expires_at,
        "key_expired": is_key_expired(&rec.key_expires_at),
        "bound_peers": bound_peers,
        "created_at": rec.created_at,
        "updated_at": rec.updated_at,
    })
}

async fn summarize_shared_peers(
    store: &ConfigStore,
    mesh: &MeshManager,
    force_refresh: bool,
) -> Vec<Value> {
    let self_node_id = mesh.self_node_id_cached();
    let has_node = mesh.has_node().await;
    let (catalogs, raw_grants) = tokio::join!(
        refresh_catalogs(store, mesh, force_refresh),
        async {
            if !has_node {
                return Vec::new();
            }
            tokio::time::timeout(CATALOG_LIST_NODES_TIMEOUT, mesh.list_grants())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default()
        }
    );
    let catalog_map: HashMap<String, CatalogPeer> = catalogs
        .into_iter()
        .map(|peer| (peer.node_id.clone(), peer))
        .collect();
    let grant_map: HashMap<String, String> = raw_grants
        .into_iter()
        .filter(|g| {
            g.revoked_at.is_none()
                && g.owner_node_id != self_node_id
                && g.scopes.iter().any(|s| s == SCOPE_COMPUTE)
        })
        .map(|g| (g.owner_node_id, g.id))
        .collect();

    let mut rows: Vec<(bool, bool, String, Value)> = Vec::new();
    let mut seen_nodes = HashSet::new();

    for node in mesh.cached_compute_share_nodes() {
        seen_nodes.insert(node.node_id.clone());
        let compute_only = !matches!(node.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
            && !node.scopes.iter().any(|s| s == SCOPE_WORKBENCH)
            && node.scopes.iter().any(|s| s == SCOPE_COMPUTE);
        let cat = catalog_map.get(&node.node_id);
        let providers: Vec<Value> = cat
            .map(|c| {
                c.providers
                    .iter()
                    .map(|p| {
                        json!({
                            "id": p.id,
                            "vendor": p.vendor,
                            "protocol": p.protocol,
                            "model_count": p.models.len(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let acp_agents: Vec<Value> = cat
            .map(|c| {
                c.acp_agents
                    .iter()
                    .map(|a| {
                        json!({
                            "id": a.id,
                            "name": a.name,
                            "available": a.available,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !compute_only && providers.is_empty() && acp_agents.is_empty() {
            continue;
        }
        let name = if node.name.trim().is_empty() {
            cat.map(|c| c.name.clone())
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| "共享设备".to_owned())
        } else {
            node.name.clone()
        };
        let grant_id = if compute_only {
            grant_map.get(&node.node_id).cloned().unwrap_or_default()
        } else {
            String::new()
        };
        rows.push((
            !compute_only,
            !node.online,
            name.to_ascii_lowercase(),
            json!({
                "node_id": node.node_id,
                "name": name,
                "os": node.os,
                "online": node.online,
                "compute_only": compute_only,
                "grant_id": grant_id,
                "providers": providers,
                "acp_agents": acp_agents,
            }),
        ));
    }

    for (node_id, cat) in catalog_map {
        if !seen_nodes.insert(node_id.clone()) {
            continue;
        }
        if !cat.compute_only && cat.providers.is_empty() && cat.acp_agents.is_empty() {
            continue;
        }
        let providers: Vec<Value> = cat
            .providers
            .iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "vendor": p.vendor,
                    "protocol": p.protocol,
                    "model_count": p.models.len(),
                })
            })
            .collect();
        let acp_agents: Vec<Value> = cat
            .acp_agents
            .iter()
            .map(|a| {
                json!({
                    "id": a.id,
                    "name": a.name,
                    "available": a.available,
                })
            })
            .collect();
        let grant_id = if cat.compute_only {
            grant_map.get(&node_id).cloned().unwrap_or_default()
        } else {
            String::new()
        };
        rows.push((
            !cat.compute_only,
            !cat.online,
            cat.name.to_ascii_lowercase(),
            json!({
                "node_id": node_id,
                "name": cat.name,
                "os": cat.os,
                "online": cat.online,
                "compute_only": cat.compute_only,
                "grant_id": grant_id,
                "providers": providers,
                "acp_agents": acp_agents,
            }),
        ));
    }

    rows.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    rows.into_iter().map(|(_, _, _, v)| v).collect()
}

pub async fn get_share(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    local_only(&req)?;
    let force_refresh = query_wants_refresh(req.uri().query());
    let share_store = load_store(&state.config);
    let (union_providers, union_acps) = union_enabled_records(&share_store.records);
    let providers = state.llm.api().local_providers();
    let models = state.llm.api().catalog_models_nonblocking(false).await;
    let provider_views: Vec<Value> = providers
        .into_iter()
        .map(|provider| {
            let count = models
                .iter()
                .filter(|model| model.enabled && model.provider_id == provider.id)
                .count();
            json!({
                "id": provider.id,
                "vendor": provider.vendor,
                "base_url": provider.base_url,
                "has_api_key": !provider.api_key.trim().is_empty(),
                "enabled": provider.enabled,
                "model_count": count,
                "protocol": provider.default_protocol.as_str(),
            })
        })
        .collect();
    let acp_agents: Vec<Value> = state
        .llm
        .acp()
        .list_agents()
        .into_iter()
        .map(|agent| json!({ "id": agent.id, "name": agent.name, "available": agent.available }))
        .collect();
    let (peers, mesh_node_map) = match mesh {
        Some(Extension(mesh)) => {
            let peers = summarize_shared_peers(&state.config, &mesh, force_refresh).await;
            let map: HashMap<String, NodeSummary> = mesh
                .cached_compute_share_nodes()
                .into_iter()
                .map(|n| (n.node_id.clone(), n))
                .collect();
            (peers, map)
        }
        None => (Vec::new(), HashMap::new()),
    };
    let records: Vec<Value> = share_store
        .records
        .iter()
        .map(|rec| record_to_json(rec, &mesh_node_map))
        .collect();
    Ok(Json(json!({
        "records": records,
        "provider_ids": union_providers,
        "acp_ids": union_acps,
        "updated_at": share_store.updated_at,
        "providers": provider_views,
        "acp_agents": acp_agents,
        "peers": peers,
    })))
}

#[derive(Debug, Deserialize)]
pub struct UpdateShareBody {
    #[serde(default)]
    pub provider_ids: Vec<String>,
    #[serde(default)]
    pub acp_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateShareRecordBody {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub provider_ids: Vec<String>,
    #[serde(default)]
    pub acp_ids: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdateShareRecordBody {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub provider_ids: Option<Vec<String>>,
    #[serde(default)]
    pub acp_ids: Option<Vec<String>>,
}

pub async fn create_record(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    local_only(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: CreateShareRecordBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let provider_ids = normalize_ids(&body.provider_ids)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    let acp_ids = normalize_ids(&body.acp_ids)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    if provider_ids.is_empty() && acp_ids.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请至少勾选一个要开放的 API 渠道或 ACP 引擎",
        ));
    }

    let mut store_data = load_store(&state.config);
    if store_data.records.len() >= MAX_SHARE_RECORDS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("最多创建 {MAX_SHARE_RECORDS} 条算力分享记录"),
        ));
    }
    let name = normalize_record_name(body.name.as_deref(), &store_data.records)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let invite = tokio::time::timeout(
        INVITE_CREATE_TIMEOUT,
        mesh.create_pair_invite(
            vec![SCOPE_COMPUTE.to_owned()],
            Some(KEY_TTL_SECS),
            astmora_mesh::PairInviteMode::PeerGrant,
        ),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "连接 Astmora Hub 生成密钥超时，请检查 Mesh 连接状态后重试",
        )
    })?
    .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;

    let claim_token = new_claim_token();
    let full_key = append_share_param(&invite.pair_uri, &claim_token);
    let now = Utc::now().to_rfc3339();
    let record = ComputeShareRecord {
        id: new_record_id(),
        name,
        enabled: body.enabled,
        provider_ids,
        acp_ids,
        key: full_key,
        key_code: invite.code,
        key_expires_at: invite.expires_at,
        claim_token,
        bound_peers: Vec::new(),
        legacy_fallback: false,
        created_at: now.clone(),
        updated_at: now,
    };
    store_data.records.insert(0, record.clone());
    save_store(&state.config, &store_data).map_err(|e| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("保存算力分享失败：{e}"))
    })?;

    Ok(Json(json!({
        "ok": true,
        "record": record_to_json(&record, &HashMap::new()),
    })))
}

pub async fn update_record(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    local_only(&req)?;
    let id = id.trim().to_owned();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: UpdateShareRecordBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;

    let mut store_data = load_store(&state.config);
    let idx = store_data
        .records
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "找不到该算力分享记录"))?;

    let next_providers = match body.provider_ids {
        Some(raw) => normalize_ids(&raw).map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?,
        None => store_data.records[idx].provider_ids.clone(),
    };
    let next_acps = match body.acp_ids {
        Some(raw) => normalize_ids(&raw).map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?,
        None => store_data.records[idx].acp_ids.clone(),
    };
    if next_providers.is_empty() && next_acps.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请至少保留一个开放的 API 渠道或 ACP 引擎",
        ));
    }
    if let Some(raw_name) = body.name {
        let trimmed = raw_name.trim();
        if !trimmed.is_empty() {
            if trimmed.chars().count() > MAX_RECORD_NAME_CHARS {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("分享名称不能超过 {MAX_RECORD_NAME_CHARS} 个字符"),
                ));
            }
            if trimmed.chars().any(|c| c.is_control()) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "分享名称不能包含控制字符",
                ));
            }
            store_data.records[idx].name = trimmed.to_owned();
        }
    }
    if let Some(enabled) = body.enabled {
        store_data.records[idx].enabled = enabled;
    }
    store_data.records[idx].provider_ids = next_providers;
    store_data.records[idx].acp_ids = next_acps;
    store_data.records[idx].updated_at = Utc::now().to_rfc3339();
    let updated = store_data.records[idx].clone();
    save_store(&state.config, &store_data).map_err(|e| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("保存算力分享失败：{e}"))
    })?;

    let mesh_node_map: HashMap<String, NodeSummary> = mesh
        .map(|Extension(m)| {
            m.cached_compute_share_nodes()
                .into_iter()
                .map(|n| (n.node_id.clone(), n))
                .collect()
        })
        .unwrap_or_default();

    Ok(Json(json!({
        "ok": true,
        "record": record_to_json(&updated, &mesh_node_map),
    })))
}

pub async fn rotate_record_key(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    local_only(&req)?;
    let id = id.trim().to_owned();
    let mut store_data = load_store(&state.config);
    let idx = store_data
        .records
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "找不到该算力分享记录"))?;

    let invite = tokio::time::timeout(
        INVITE_CREATE_TIMEOUT,
        mesh.create_pair_invite(
            vec![SCOPE_COMPUTE.to_owned()],
            Some(KEY_TTL_SECS),
            astmora_mesh::PairInviteMode::PeerGrant,
        ),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "连接 Astmora Hub 生成密钥超时，请检查 Mesh 连接状态后重试",
        )
    })?
    .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;

    let claim_token = new_claim_token();
    store_data.records[idx].claim_token = claim_token.clone();
    store_data.records[idx].key = append_share_param(&invite.pair_uri, &claim_token);
    store_data.records[idx].key_code = invite.code;
    store_data.records[idx].key_expires_at = invite.expires_at;
    store_data.records[idx].updated_at = Utc::now().to_rfc3339();
    let updated = store_data.records[idx].clone();
    save_store(&state.config, &store_data).map_err(|e| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("刷新分享密钥失败：{e}"))
    })?;

    let mesh_node_map: HashMap<String, NodeSummary> = mesh
        .cached_compute_share_nodes()
        .into_iter()
        .map(|n| (n.node_id.clone(), n))
        .collect();
    Ok(Json(json!({
        "ok": true,
        "record": record_to_json(&updated, &mesh_node_map),
    })))
}

pub async fn delete_record(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    local_only(&req)?;
    let id = id.trim().to_owned();
    let mut store_data = load_store(&state.config);
    let idx = store_data
        .records
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "找不到该算力分享记录"))?;
    let removed = store_data.records.remove(idx);
    save_store(&state.config, &store_data).map_err(|e| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("删除算力分享失败：{e}"))
    })?;

    let still_bound: HashSet<String> = store_data
        .records
        .iter()
        .flat_map(|r| r.bound_peers.iter().map(|p| p.node_id.clone()))
        .collect();
    let orphan_peers: HashSet<String> = removed
        .bound_peers
        .into_iter()
        .map(|p| p.node_id)
        .filter(|nid| !still_bound.contains(nid))
        .collect();

    if let Some(Extension(mesh)) = mesh {
        let self_node_id = mesh.self_node_id_cached();
        let revoke_all_unclaimed = removed.legacy_fallback && store_data.records.is_empty();
        if (!orphan_peers.is_empty() || revoke_all_unclaimed) && !self_node_id.is_empty() {
            // The local share record is already deleted (so peers are blocked immediately).
            // Revoke corresponding Hub peer-grants in the background with bounded timeouts so
            // slow/offline Mesh Hub responses never hang the UI delete button.
            tokio::spawn(async move {
                let grants = match tokio::time::timeout(
                    Duration::from_secs(5),
                    mesh.list_grants(),
                )
                .await
                {
                    Ok(Ok(list)) => list,
                    _ => return,
                };
                for grant in grants {
                    if !is_outbound_compute_only_grant(
                        &grant.owner_node_id,
                        &self_node_id,
                        &grant.scopes,
                        grant.revoked_at.as_deref(),
                    ) {
                        continue;
                    }
                    if revoke_all_unclaimed || orphan_peers.contains(&grant.peer_node_id) {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(5),
                            mesh.revoke_grant(&grant.id),
                        )
                        .await;
                    }
                }
            });
        }
    }

    Ok(Json(json!({ "ok": true, "revoked_grants": Vec::<String>::new() })))
}

pub async fn put_share(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    local_only(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: UpdateShareBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let publication = publication_from_body(&body)?;
    save_publication(&state.config, &publication).map_err(|e| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("保存算力分享失败：{e}"))
    })?;
    Ok(Json(json!({
        "ok": true,
        "provider_ids": publication.provider_ids,
        "acp_ids": publication.acp_ids,
        "updated_at": publication.updated_at,
    })))
}

pub async fn create_key(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    local_only(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: UpdateShareBody = if bytes.is_empty() {
        let current = load_publication(&state.config);
        UpdateShareBody {
            provider_ids: current.provider_ids,
            acp_ids: current.acp_ids,
        }
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?
    };
    let publication = publication_from_body(&body)?;
    if publication.provider_ids.is_empty() && publication.acp_ids.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请先勾选要开放的 API 渠道或 ACP 引擎",
        ));
    }
    let invite = tokio::time::timeout(
        INVITE_CREATE_TIMEOUT,
        mesh.create_pair_invite(
            vec![SCOPE_COMPUTE.to_owned()],
            Some(KEY_TTL_SECS),
            astmora_mesh::PairInviteMode::PeerGrant,
        ),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "连接 Astmora Hub 生成密钥超时，请检查 Mesh 连接状态后重试",
        )
    })?
    .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;

    let mut store_data = load_store(&state.config);
    let claim_token = new_claim_token();
    let full_key = append_share_param(&invite.pair_uri, &claim_token);
    let now = Utc::now().to_rfc3339();
    let name = normalize_record_name(None, &store_data.records).unwrap_or_else(|_| "算力分享".to_owned());
    let record = ComputeShareRecord {
        id: new_record_id(),
        name,
        enabled: true,
        provider_ids: publication.provider_ids.clone(),
        acp_ids: publication.acp_ids.clone(),
        key: full_key.clone(),
        key_code: invite.code.clone(),
        key_expires_at: invite.expires_at.clone(),
        claim_token,
        bound_peers: Vec::new(),
        legacy_fallback: false,
        created_at: now.clone(),
        updated_at: now,
    };
    store_data.records.insert(0, record.clone());
    save_store(&state.config, &store_data).map_err(|e| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("保存算力分享失败：{e}"))
    })?;

    Ok(Json(json!({
        "ok": true,
        "code": invite.code,
        "pair_uri": full_key,
        "expires_at": invite.expires_at,
        "scopes": invite.scopes,
        "provider_ids": publication.provider_ids,
        "acp_ids": publication.acp_ids,
        "record": record_to_json(&record, &HashMap::new()),
    })))
}

fn is_outbound_compute_only_grant(
    owner_node_id: &str,
    self_node_id: &str,
    scopes: &[String],
    revoked_at: Option<&str>,
) -> bool {
    if revoked_at.is_some() || self_node_id.is_empty() || owner_node_id != self_node_id {
        return false;
    }
    let mut unique: Vec<&str> = scopes.iter().map(|s| s.as_str()).collect();
    unique.sort_unstable();
    unique.dedup();
    unique.len() == 1 && unique[0] == SCOPE_COMPUTE
}

pub async fn delete_share(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    local_only(&req)?;
    let mut store_data = load_store(&state.config);
    for rec in &mut store_data.records {
        rec.enabled = false;
        rec.updated_at = Utc::now().to_rfc3339();
    }
    save_store(&state.config, &store_data).map_err(|e| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("关闭算力分享失败：{e}"))
    })?;
    let self_node_id = mesh.self_node_id_cached();
    if !self_node_id.is_empty() {
        tokio::spawn(async move {
            let grants = match tokio::time::timeout(Duration::from_secs(5), mesh.list_grants()).await
            {
                Ok(Ok(list)) => list,
                _ => return,
            };
            for grant in grants {
                if is_outbound_compute_only_grant(
                    &grant.owner_node_id,
                    &self_node_id,
                    &grant.scopes,
                    grant.revoked_at.as_deref(),
                ) {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(5),
                        mesh.revoke_grant(&grant.id),
                    )
                    .await;
                }
            }
        });
    }
    Ok(Json(json!({ "ok": true, "revoked_grants": Vec::<String>::new() })))
}

fn publication_from_body(body: &UpdateShareBody) -> Result<ComputePublication, ApiError> {
    Ok(ComputePublication {
        provider_ids: normalize_ids(&body.provider_ids)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?,
        acp_ids: normalize_ids(&body.acp_ids)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?,
        updated_at: Utc::now().to_rfc3339(),
    })
}

#[derive(Debug, Deserialize)]
struct ClaimBody {
    token: String,
}

pub async fn rpc_claim(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let peer = peer_or_forbid(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: ClaimBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let peer_name = mesh.as_ref().and_then(|Extension(m)| {
        m.cached_compute_share_nodes()
            .into_iter()
            .find(|n| n.node_id == peer.remote_node_id)
            .map(|n| n.name)
    });
    let Some((record_id, enabled)) = bind_peer_by_claim(
        &state.config,
        &body.token,
        &peer.remote_node_id,
        peer_name.as_deref(),
    ) else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "算力分享密钥无效或已失效",
        ));
    };
    Ok(Json(json!({
        "ok": true,
        "record_id": record_id,
        "enabled": enabled,
    })))
}

/// Called on the consumer machine right after redeeming a Mesh pair invite.
/// If the URI carried a `&share=<claim_token>` parameter, persists it as a pending
/// claim and attempts immediate authenticated binding with the owner node.
pub async fn handle_redeemed_share_claim(
    store: &ConfigStore,
    mesh: &MeshManager,
    code_or_uri: &str,
    owner_node_id: &str,
) {
    let Some(token) = extract_share_claim_token(code_or_uri) else {
        return;
    };
    store_pending_claim(store, owner_node_id, &token);
    if send_share_claim(mesh, owner_node_id, &token).await {
        clear_pending_claim(store, owner_node_id);
    }
}

async fn send_share_claim(mesh: &MeshManager, owner_node_id: &str, token: &str) -> bool {
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
        let Ok(tunnel) = mesh.open_tunnel(owner_node_id).await else {
            continue;
        };
        let url = format!(
            "{}/api/mesh/rpc/compute-share/claim",
            tunnel.local_url.trim_end_matches('/')
        );
        let resp = proxy_client()
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .timeout(Duration::from_secs(6))
            .body(json!({ "token": token }).to_string())
            .send()
            .await;
        if let Ok(r) = resp {
            if r.status().is_success() {
                return true;
            }
        }
    }
    false
}

pub async fn rpc_catalog(
    State(state): State<AppState>,
    mesh: Option<Extension<MeshManager>>,
    req: Request,
) -> Result<Response, ApiError> {
    let peer = peer_or_forbid(&req)?;
    let mut claimed = false;
    if let Some(claim_token) = req
        .headers()
        .get(SHARE_CLAIM_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let peer_name = mesh.as_ref().and_then(|Extension(m)| {
            m.cached_compute_share_nodes()
                .into_iter()
                .find(|n| n.node_id == peer.remote_node_id)
                .map(|n| n.name)
        });
        if bind_peer_by_claim(
            &state.config,
            claim_token,
            &peer.remote_node_id,
            peer_name.as_deref(),
        )
        .is_some()
        {
            claimed = true;
        }
    }
    let body = opened_catalog_for_peer(&state, &peer).await;
    let payload = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    let mut response = Response::new(Body::from(payload));
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if claimed {
        response
            .headers_mut()
            .insert(SHARE_CLAIMED_HEADER, HeaderValue::from_static("1"));
    }
    Ok(response)
}

pub async fn rpc_forward(
    State(state): State<AppState>,
    Path((provider_id, rest)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    let peer = peer_or_forbid(&req)?;
    forward_provider(&state, &peer, &provider_id, &rest, req).await
}

async fn forward_provider(
    state: &AppState,
    peer: &MeshPeerContext,
    provider_id: &str,
    rest: &str,
    req: Request,
) -> Result<Response, ApiError> {
    let provider_id = provider_id.trim();
    if !provider_is_open_for_peer(&state.config, peer, provider_id) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "该 API 渠道没有开放或该分享已停用",
        ));
    }
    let path = allowed_forward_path(rest)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "不支持的模型调用路径"))?;
    let provider = state
        .llm
        .api()
        .local_providers()
        .into_iter()
        .find(|item| item.id == provider_id && item.enabled)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "渠道不存在或已停用"))?;
    let bytes = axum::body::to_bytes(req.into_body(), MAX_FORWARD_BODY)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let url = upstream_url(&provider.base_url, path);

    let mut effective_key = provider.api_key.trim().to_owned();
    let mut used_oauth = false;
    if effective_key.is_empty() {
        if let Ok(Some(token)) = state
            .llm
            .api()
            .resolve_provider_oauth_token(&provider.id, &provider.base_url, false)
            .await
        {
            effective_key = token;
            used_oauth = true;
        }
    }

    let forward_body: Vec<u8> = if used_oauth && path == "/v1/responses" {
        if let Ok(mut json_val) = serde_json::from_slice::<Value>(&bytes) {
            astmora_core::llm::sanitize_openai_oauth_responses_payload(&mut json_val);
            serde_json::to_vec(&json_val).unwrap_or_else(|_| bytes.to_vec())
        } else {
            bytes.to_vec()
        }
    } else {
        bytes.to_vec()
    };

    let build_outbound = |auth_key: &str| {
        let mut outbound = state
            .llm
            .api()
            .http_client()
            .post(&url)
            .header(CONTENT_TYPE, "application/json")
            .header("accept", "text/event-stream, application/json")
            .body(forward_body.clone());
        if !auth_key.is_empty() {
            if provider.default_protocol == Protocol::AnthropicMessages {
                outbound = outbound.header("x-api-key", auth_key);
            } else {
                outbound = outbound.bearer_auth(auth_key);
            }
        }
        if provider.default_protocol == Protocol::AnthropicMessages {
            outbound = outbound.header("anthropic-version", "2023-06-01");
        }
        if let Some(headers) = provider.extra_headers.as_object() {
            for (name, value) in headers {
                let Some(text) = value.as_str() else { continue };
                if text.is_empty() || is_hop_header(name) {
                    continue;
                }
                if let Ok(header_name) = http_header_name(name) {
                    if let Ok(header_value) = HeaderValue::from_str(text) {
                        outbound = outbound.header(header_name, header_value);
                    }
                }
            }
        }
        outbound
    };

    let mut upstream = build_outbound(&effective_key).send().await.map_err(|e| {
        ApiError::new(StatusCode::BAD_GATEWAY, format!("上游渠道调用失败：{e}"))
    })?;
    if upstream.status() == StatusCode::UNAUTHORIZED && used_oauth {
        if let Ok(Some(fresh)) = state
            .llm
            .api()
            .resolve_provider_oauth_token(&provider.id, &provider.base_url, true)
            .await
        {
            upstream = build_outbound(&fresh).send().await.map_err(|e| {
                ApiError::new(StatusCode::BAD_GATEWAY, format!("上游渠道调用失败：{e}"))
            })?;
        }
    }
    Ok(stream_response(upstream))
}

fn http_header_name(name: &str) -> Result<axum::http::HeaderName, ()> {
    axum::http::HeaderName::from_bytes(name.as_bytes()).map_err(|_| ())
}

fn is_hop_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "te"
            | "trailer"
            | "keep-alive"
            | "authorization"
            | "proxy-authorization"
    )
}

fn stream_response(upstream: reqwest::Response) -> Response {
    let status = upstream.status();
    let content_type = upstream.headers().get(CONTENT_TYPE).cloned();
    let mut response = Response::new(Body::from_stream(upstream.bytes_stream()));
    *response.status_mut() = status;
    if let Some(content_type) = content_type {
        response.headers_mut().insert(CONTENT_TYPE, content_type);
    }
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    response
}

pub async fn proxy_forward(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    Path((node_id, provider_id, rest)): Path<(String, String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机内部引擎调用共享渠道代理",
        ));
    }
    let node_id = node_id.trim();
    let provider_id = provider_id.trim();
    if node_id.is_empty() || provider_id.is_empty() || allowed_forward_path(&rest).is_none() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "无效的共享渠道调用"));
    }
    if !known_share_node(&state.config, &mesh, node_id).await {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "这台共享设备不在当前组网或算力授权里",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), MAX_FORWARD_BODY)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let tunnel = mesh.open_tunnel(node_id).await.map_err(|msg| {
        ApiError::new(StatusCode::BAD_GATEWAY, format!("连接共享设备失败：{msg}"))
    })?;
    let url = format!(
        "{}/api/mesh/rpc/compute-share/forward/{}/{}",
        tunnel.local_url.trim_end_matches('/'),
        path_segment(provider_id),
        rest.trim().trim_matches('/')
    );
    let upstream = proxy_client()
        .post(url)
        .header(CONTENT_TYPE, "application/json")
        .header("accept", "text/event-stream, application/json")
        .body(bytes.to_vec())
        .send()
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("共享渠道转发失败：{e}")))?;
    Ok(stream_response(upstream))
}

async fn known_share_node(store: &ConfigStore, mesh: &MeshManager, node_id: &str) -> bool {
    if mesh
        .cached_compute_share_nodes()
        .iter()
        .any(|node| node.node_id == node_id)
    {
        return true;
    }
    let _ = refresh_catalogs(store, mesh, true).await;
    mesh.cached_compute_share_nodes()
        .iter()
        .any(|node| node.node_id == node_id)
        || cached_peers(mesh).iter().any(|peer| peer.node_id == node_id)
}

fn is_catalog_probe_eligible(node: &NodeSummary) -> bool {
    node.online && !crate::mesh::is_non_workbench_peer(node)
}

async fn refresh_catalogs(
    store: &ConfigStore,
    mesh: &MeshManager,
    force: bool,
) -> Vec<CatalogPeer> {
    if !force {
        if let Some((fetched_at, peers)) = mesh.compute_catalogs() {
            if fetched_at.elapsed() < CATALOG_TTL {
                return decode_peers(&peers);
            }
        }
    }
    if !mesh.has_node().await {
        return cached_peers(mesh);
    }
    let _ = tokio::time::timeout(CATALOG_LIST_NODES_TIMEOUT, mesh.list_nodes()).await;
    let nodes: Vec<NodeSummary> = mesh
        .cached_compute_share_nodes()
        .into_iter()
        .filter(is_catalog_probe_eligible)
        .collect();
    let fetches = nodes.into_iter().map(|node| {
        let mesh = mesh.clone();
        let store = store.clone();
        async move {
            tokio::time::timeout(
                CATALOG_PEER_TOTAL_TIMEOUT,
                fetch_peer_catalog(&store, &mesh, node),
            )
            .await
            .ok()
            .flatten()
        }
    });
    let peers: Vec<CatalogPeer> = join_all(fetches).await.into_iter().flatten().collect();
    mesh.set_compute_catalogs(
        peers
            .iter()
            .filter_map(|peer| serde_json::to_value(peer).ok())
            .collect(),
    );
    peers
}

async fn fetch_peer_catalog(
    store: &ConfigStore,
    mesh: &MeshManager,
    node: NodeSummary,
) -> Option<CatalogPeer> {
    let tunnel = tokio::time::timeout(CATALOG_TUNNEL_TIMEOUT, mesh.open_tunnel(&node.node_id))
        .await
        .ok()?
        .ok()?;
    let url = format!(
        "{}/api/mesh/rpc/compute-share/catalog",
        tunnel.local_url.trim_end_matches('/')
    );
    let mut req = proxy_client().get(url).timeout(CATALOG_HTTP_TIMEOUT);
    let pending = pending_claim_for_owner(store, &node.node_id);
    if let Some(ref token) = pending {
        req = req.header(SHARE_CLAIM_HEADER, token);
    }
    let response = req.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    if pending.is_some()
        && response
            .headers()
            .get(SHARE_CLAIMED_HEADER)
            .and_then(|v| v.to_str().ok())
            == Some("1")
    {
        clear_pending_claim(store, &node.node_id);
    }
    let body: Value = response.json().await.ok()?;
    let providers = body
        .get("providers")
        .cloned()
        .and_then(|value| serde_json::from_value::<Vec<CatalogProvider>>(value).ok())
        .unwrap_or_default();
    let acp_agents = body
        .get("acp_agents")
        .cloned()
        .and_then(|value| serde_json::from_value::<Vec<CatalogAgent>>(value).ok())
        .unwrap_or_default();
    let compute_only = !matches!(node.relation, PeerRelation::SelfAccount | PeerRelation::MeshGroup)
        && !node.scopes.iter().any(|scope| scope == SCOPE_WORKBENCH)
        && node.scopes.iter().any(|scope| scope == SCOPE_COMPUTE);
    Some(CatalogPeer {
        node_id: node.node_id,
        name: if node.name.trim().is_empty() {
            "共享设备".to_owned()
        } else {
            node.name
        },
        os: node.os,
        online: node.online,
        compute_only,
        providers,
        acp_agents,
    })
}

fn cached_peers(mesh: &MeshManager) -> Vec<CatalogPeer> {
    mesh.compute_catalogs()
        .map(|(_, peers)| decode_peers(&peers))
        .unwrap_or_default()
}

fn decode_peers(raw: &[Value]) -> Vec<CatalogPeer> {
    raw.iter()
        .filter_map(|value| serde_json::from_value::<CatalogPeer>(value.clone()).ok())
        .collect()
}

async fn install_share_routes(
    state: &AppState,
    mesh: &MeshManager,
    port: u16,
) -> Vec<CatalogPeer> {
    let peers = refresh_catalogs(&state.config, mesh, false).await;
    register_peer_routes(state, port, &peers);
    peers
}

pub async fn ensure_share_model(
    state: &AppState,
    mesh: &MeshManager,
    port: u16,
    model_id: &str,
) -> bool {
    let Some(parsed) = parse_share_model_id(model_id) else {
        return false;
    };
    let peers = refresh_catalogs(&state.config, mesh, false).await;
    let Some(peer) = peers.iter().find(|peer| peer.node_id == parsed.node_id) else {
        return false;
    };
    let Some(provider) = peer
        .providers
        .iter()
        .find(|provider| provider.id == parsed.provider_id)
    else {
        return false;
    };
    let Some(model) = provider
        .models
        .iter()
        .find(|model| model.upstream_model == parsed.upstream_model)
    else {
        return false;
    };
    register_route(state, port, peer, provider, model);
    true
}

fn register_peer_routes(state: &AppState, port: u16, peers: &[CatalogPeer]) {
    for peer in peers {
        for provider in &peer.providers {
            for model in &provider.models {
                register_route(state, port, peer, provider, model);
            }
        }
    }
}

fn register_route(
    state: &AppState,
    port: u16,
    peer: &CatalogPeer,
    provider: &CatalogProvider,
    model: &CatalogModel,
) {
    let protocol = Protocol::parse(&provider.protocol).unwrap_or_default();
    let model_id = share_model_id(&peer.node_id, &provider.id, &model.upstream_model);
    let provider_id = format!(
        "share.{}",
        encode_part(&format!("{}:{}", peer.node_id, provider.id))
    );
    state.llm.api().register_route_sync(ModelRoute {
        model_id,
        provider_id,
        vendor: Vendor::resolve(&provider.vendor, &provider.id, "", &model.upstream_model),
        protocol,
        upstream_model: model.upstream_model.clone(),
        base_url: format!(
            "http://127.0.0.1:{port}/api/compute-share/proxy/{}/{}",
            path_segment(&peer.node_id),
            path_segment(&provider.id)
        ),
        endpoint_path: None,
        api_key: String::new(),
        extra_headers: json!({}),
        context_tokens: if model.context_tokens == 0 {
            128_000
        } else {
            model.context_tokens
        },
        strict_protocol: true,
    });
}

pub fn shared_provider_groups(peers: &[Value]) -> (Vec<Value>, Vec<Value>, Vec<String>) {
    let peers = decode_peers(peers);
    let mut groups = Vec::new();
    let mut models = Vec::new();
    let mut flat = Vec::new();
    for peer in peers {
        for provider in peer.providers {
            let provider_key = format!(
                "share.{}",
                encode_part(&format!("{}:{}", peer.node_id, provider.id))
            );
            let mut ids = Vec::new();
            for model in &provider.models {
                let id = share_model_id(&peer.node_id, &provider.id, &model.upstream_model);
                ids.push(id.clone());
                flat.push(id.clone());
                models.push(json!({
                    "id": id,
                    "provider_id": provider_key,
                    "upstream_model": model.upstream_model,
                    "protocol": provider.protocol,
                    "context_tokens": model.context_tokens,
                    "vendor": provider.vendor,
                }));
            }
            if ids.is_empty() {
                continue;
            }
            let name = if provider.vendor.trim().is_empty() {
                format!("{} · {}", peer.name, provider.id)
            } else {
                format!("{} · {}", peer.name, provider.vendor)
            };
            groups.push(json!({
                "id": provider_key,
                "name": name,
                "vendor": provider.vendor,
                "models": ids,
            }));
        }
    }
    (groups, models, flat)
}

pub fn shared_client_rows(peers: &[Value]) -> Vec<Value> {
    decode_peers(peers)
        .into_iter()
        .filter(|peer| peer.compute_only)
        .map(|peer| {
            json!({
                "id": format!("mesh:{}", peer.node_id),
                "kind": "mesh",
                "role": "acp",
                "name": peer.name,
                "workspace": "",
                "address": format!("mesh://{}", &peer.node_id[..peer.node_id.len().min(12)]),
                "os": peer.os,
                "online": peer.online,
                "connections": if peer.online { 1 } else { 0 },
                "hands": false,
                "acp_agents": peer.acp_agents.into_iter().map(|agent| json!({
                    "id": agent.id,
                    "name": agent.name,
                    "available": agent.available,
                })).collect::<Vec<_>>(),
                "mesh_node_id": peer.node_id,
                "last_seen": "",
                "created_at": "",
                "work": false,
                "source": "compute-share",
            })
        })
        .collect()
}

pub async fn prepare_model_catalog(
    state: &AppState,
    mesh: &MeshManager,
    daemon: &DaemonManager,
) -> (Vec<Value>, Vec<Value>, Vec<String>) {
    let peers = install_share_routes(state, mesh, daemon.loopback_port()).await;
    let encoded: Vec<Value> = peers
        .iter()
        .filter_map(|peer| serde_json::to_value(peer).ok())
        .collect();
    shared_provider_groups(&encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> ConfigStore {
        ConfigStore::in_memory().unwrap()
    }

    fn ext_peer(node_id: &str) -> MeshPeerContext {
        MeshPeerContext {
            remote_node_id: node_id.to_owned(),
            account_id: format!("acc_{node_id}"),
            is_same_account: false,
            is_same_mesh_group: false,
            scopes: vec![SCOPE_COMPUTE.to_owned()],
        }
    }

    fn same_account_peer(node_id: &str) -> MeshPeerContext {
        MeshPeerContext {
            remote_node_id: node_id.to_owned(),
            account_id: "acc_self".to_owned(),
            is_same_account: true,
            is_same_mesh_group: false,
            scopes: vec![SCOPE_WORKBENCH.to_owned()],
        }
    }

    #[test]
    fn share_model_id_roundtrips_special_characters() {
        let id = share_model_id("node_a", "provider/one", "vendor/gpt-4o");
        let parsed = parse_share_model_id(&id).unwrap();
        assert_eq!(parsed.node_id, "node_a");
        assert_eq!(parsed.provider_id, "provider/one");
        assert_eq!(parsed.upstream_model, "vendor/gpt-4o");
    }

    #[test]
    fn forward_path_allowlist() {
        assert_eq!(
            allowed_forward_path("v1/chat/completions"),
            Some("/v1/chat/completions")
        );
        assert_eq!(allowed_forward_path("/v1/messages"), Some("/v1/messages"));
        assert!(allowed_forward_path("v1/models").is_none());
        assert!(allowed_forward_path("../tool").is_none());
    }

    #[test]
    fn upstream_url_does_not_duplicate_v1() {
        assert_eq!(
            upstream_url("https://api.example.com/v1", "/v1/chat/completions"),
            "https://api.example.com/v1/chat/completions"
        );
        assert_eq!(
            upstream_url("https://api.example.com", "/v1/messages"),
            "https://api.example.com/v1/messages"
        );
        assert_eq!(
            upstream_url("https://ark.cn-beijing.volces.com/api/v3", "/v1/responses"),
            "https://ark.cn-beijing.volces.com/api/v3/responses"
        );
    }

    #[test]
    fn normalize_ids_rejects_duplicates_and_whitespace() {
        let ids = normalize_ids(&[" a ".into(), "a".into(), "b".into()]).unwrap();
        assert_eq!(ids, vec!["a".to_string(), "b".to_string()]);
        assert!(normalize_ids(&["bad id".into()]).is_err());
    }

    #[test]
    fn delete_share_only_revokes_outbound_compute_grants() {
        let compute = vec![SCOPE_COMPUTE.to_owned()];
        assert!(is_outbound_compute_only_grant(
            "self-node",
            "self-node",
            &compute,
            None
        ));
        assert!(!is_outbound_compute_only_grant(
            "remote-peer",
            "self-node",
            &compute,
            None
        ));
        assert!(!is_outbound_compute_only_grant(
            "self-node",
            "self-node",
            &compute,
            Some("2026-12-08T00:00:00Z")
        ));
    }

    #[test]
    fn share_param_append_and_extract_roundtrip() {
        let uri = "astmora://mesh-pair?hub=http%3A%2F%2F1.2.3.4%3A16990&node=abc&code=pair_123";
        let full = append_share_param(uri, "cst_abc123_xyz");
        assert_eq!(
            extract_share_claim_token(&full).as_deref(),
            Some("cst_abc123_xyz")
        );
        assert_eq!(extract_share_claim_token(uri), None);
        assert_eq!(extract_share_claim_token("pair_123"), None);
    }

    #[test]
    fn per_record_isolation_and_enable_disable_toggle() {
        let store = test_config();
        let future = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        let data = ComputeShareStore {
            records: vec![
                ComputeShareRecord {
                    id: "cs_a".into(),
                    name: "给小明".into(),
                    enabled: true,
                    provider_ids: vec!["env-default".into()],
                    acp_ids: vec!["claude".into()],
                    key: "astmora://mesh-pair?code=pair_a&share=cst_a".into(),
                    key_code: "pair_a".into(),
                    key_expires_at: future.clone(),
                    claim_token: "cst_a".into(),
                    bound_peers: Vec::new(),
                    legacy_fallback: false,
                    created_at: Utc::now().to_rfc3339(),
                    updated_at: Utc::now().to_rfc3339(),
                },
                ComputeShareRecord {
                    id: "cs_b".into(),
                    name: "给小红".into(),
                    enabled: true,
                    provider_ids: vec!["ark".into()],
                    acp_ids: vec!["codex".into()],
                    key: "astmora://mesh-pair?code=pair_b&share=cst_b".into(),
                    key_code: "pair_b".into(),
                    key_expires_at: future,
                    claim_token: "cst_b".into(),
                    bound_peers: Vec::new(),
                    legacy_fallback: false,
                    created_at: Utc::now().to_rfc3339(),
                    updated_at: Utc::now().to_rfc3339(),
                },
            ],
            ..Default::default()
        };
        save_store(&store, &data).unwrap();

        assert_eq!(
            bind_peer_by_claim(&store, "cst_a", "peer_ming", Some("小明电脑")),
            Some(("cs_a".into(), true))
        );
        assert_eq!(
            bind_peer_by_claim(&store, "cst_b", "peer_hong", Some("小红电脑")),
            Some(("cs_b".into(), true))
        );

        let ming = ext_peer("peer_ming");
        let hong = ext_peer("peer_hong");
        let stranger = ext_peer("peer_stranger");
        let self_dev = same_account_peer("peer_self");

        // Strict per-record isolation
        assert!(provider_is_open_for_peer(&store, &ming, "env-default"));
        assert!(!provider_is_open_for_peer(&store, &ming, "ark"));
        assert!(acp_is_open_for_peer(&store, &ming, "claude"));
        assert!(!acp_is_open_for_peer(&store, &ming, "codex"));

        assert!(provider_is_open_for_peer(&store, &hong, "ark"));
        assert!(!provider_is_open_for_peer(&store, &hong, "env-default"));
        assert!(acp_is_open_for_peer(&store, &hong, "codex"));
        assert!(!acp_is_open_for_peer(&store, &hong, "claude"));

        // Unbound peer gets nothing when multiple records exist
        assert_eq!(allowed_for_peer(&store, &stranger), (vec![], vec![]));

        // Same-account device gets union of enabled records
        let (self_p, self_a) = allowed_for_peer(&store, &self_dev);
        assert_eq!(self_p, vec!["env-default", "ark"]);
        assert_eq!(self_a, vec!["claude", "codex"]);

        // Disabling Ming's record immediately blocks Ming while Hong keeps working
        let mut updated = load_store(&store);
        updated.records[0].enabled = false;
        save_store(&store, &updated).unwrap();

        assert_eq!(allowed_for_peer(&store, &ming), (vec![], vec![]));
        assert!(provider_is_open_for_peer(&store, &hong, "ark"));
        assert!(acp_is_open_for_peer(&store, &hong, "codex"));
        let (self_p2, self_a2) = allowed_for_peer(&store, &self_dev);
        assert_eq!(self_p2, vec!["ark"]);
        assert_eq!(self_a2, vec!["codex"]);

        // Re-enabling Ming's record restores Ming without re-pairing
        updated.records[0].enabled = true;
        save_store(&store, &updated).unwrap();
        assert!(provider_is_open_for_peer(&store, &ming, "env-default"));
        assert!(acp_is_open_for_peer(&store, &ming, "claude"));
    }

    #[test]
    fn legacy_single_publication_migrates_cleanly() {
        let store = test_config();
        let legacy = ComputePublication {
            provider_ids: vec!["p1".into()],
            acp_ids: vec!["claude".into()],
            updated_at: "2026-12-08T00:00:00Z".into(),
        };
        store
            .save_internal_json(PUBLICATION_KEY, "legacy", &legacy)
            .unwrap();

        let loaded = load_store(&store);
        assert_eq!(loaded.records.len(), 1);
        assert_eq!(loaded.records[0].id, LEGACY_RECORD_ID);
        assert!(loaded.records[0].enabled);
        assert!(loaded.records[0].legacy_fallback);
        assert!(provider_is_open_for_peer(&store, &ext_peer("old_peer"), "p1"));
    }

    #[test]
    fn single_pending_record_auto_binds_legacy_consumer_without_claim_token() {
        let store = test_config();
        let future = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        let data = ComputeShareStore {
            records: vec![ComputeShareRecord {
                id: "cs_only".into(),
                name: "算力分享 #1".into(),
                enabled: true,
                provider_ids: vec!["p1".into()],
                acp_ids: vec!["claude".into()],
                key: "astmora://mesh-pair?code=pair_only&share=cst_only".into(),
                key_code: "pair_only".into(),
                key_expires_at: future,
                claim_token: "cst_only".into(),
                bound_peers: Vec::new(),
                legacy_fallback: false,
                created_at: Utc::now().to_rfc3339(),
                updated_at: Utc::now().to_rfc3339(),
            }],
            ..Default::default()
        };
        save_store(&store, &data).unwrap();

        let old_client = ext_peer("peer_old_client");
        assert!(provider_is_open_for_peer(&store, &old_client, "p1"));
        let reloaded = load_store(&store);
        assert_eq!(reloaded.records[0].bound_peers.len(), 1);
        assert_eq!(reloaded.records[0].bound_peers[0].node_id, "peer_old_client");
    }

    #[test]
    fn catalog_probe_skips_offline_relay_and_embedded_android_nodes() {
        let base_node = |online: bool, extra: &[(&str, Value)]| NodeSummary {
            node_id: "node_test".into(),
            account_id: "acc_test".into(),
            account_handle: None,
            account_display_name: None,
            account_avatar_url: None,
            name: "test".into(),
            mesh_ip: None,
            mesh_domain: None,
            direct_addrs: Vec::new(),
            relay_url: None,
            os: "linux".into(),
            arch: "x86_64".into(),
            online,
            last_seen_at: String::new(),
            capabilities: astmora_mesh::proto::DeviceCapabilitiesDto {
                hands: true,
                full_disk: true,
                acp_agents: Vec::new(),
                extra: extra
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), v.clone()))
                    .collect(),
            },
            relation: PeerRelation::MeshGroup,
            scopes: vec![SCOPE_WORKBENCH.into()],
            mesh_group_ids: Vec::new(),
        };

        let online_workbench = base_node(true, &[]);
        let offline_workbench = base_node(false, &[]);
        let online_relay = base_node(true, &[("node_flavor", json!("mesh-relay-fwd"))]);
        let online_embedded_vpn = base_node(true, &[("embedded_android", json!(true))]);

        assert!(is_catalog_probe_eligible(&online_workbench));
        assert!(!is_catalog_probe_eligible(&offline_workbench));
        assert!(!is_catalog_probe_eligible(&online_relay));
        assert!(!is_catalog_probe_eligible(&online_embedded_vpn));
    }
}
