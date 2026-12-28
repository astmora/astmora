//! Same-Account Mesh Agent Discovery, Zero-Space-Switch Direct Chat Proxy, and
//! Loop-Fused Agent-to-Agent Collaboration (`M1`).
//!
//! Security invariant:
//! - Remote `/api/mesh/rpc/agents*` endpoints strictly require `MeshPeerContext.is_same_account`.
//!   Cross-account `MeshGroup` members and `PeerGrant` peers receive `403 Forbidden` and must
//!   collaborate through E2EE groups (`crate::groups`).
//! - Each local agent defaults to `mesh_shared = true` (opt-out via `PATCH /api/mesh/agents/self/{id}`).
//! - Agent-to-agent `ask` and `delegate` calls propagate `(chain_id, hop_depth, visited_actors)`
//!   so cross-device call cycles are deterministically rejected before burning tokens.

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use astmora_mesh::proto::{NodeSummary, PeerRelation};
use async_trait::async_trait;
use axum::{
    body::Body,
    extract::{Extension, Path, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::Response,
    Json,
};
use chrono::Utc;
use futures::{future::join_all, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    config::ConfigStore,
    domain::{validate_id, AgentConfig, SessionKind, BRAIN_OPS_SESSION_ID},
    http::{agent_avatar_url, ApiError, AppState},
    hub_control::{CreateDirectiveInput, HubControlService},
    llm::ToolDefinition,
    mesh::{
        is_local_or_same_account_mesh_or_trusted_web, is_non_workbench_peer,
        is_same_account_mesh_peer, MeshManager,
    },
    runtime::{
        HubToolScope, Runtime, ToolActivationPolicy, ToolContext, ToolExecutionOutput,
        ToolProvider, ToolSafetyClass, TurnRequest,
    },
};

pub const MESH_AGENT_TOOL_PROVIDER_ID: &str = "astmora.mesh_agents";
pub const MESH_AGENT_TOOL_NAME: &str = "mesh_agent";

const INTERNAL_MESH_AGENT_PREFS_KEY: &str = "__astmora.mesh_agent_prefs";
const DEFAULT_MAX_HOPS: u32 = 3;
const HARD_MAX_HOPS: u32 = 6;
const PEER_CATALOG_TTL: Duration = Duration::from_secs(15);
const PEER_FETCH_TIMEOUT: Duration = Duration::from_millis(2500);
const PROXY_JSON_TIMEOUT: Duration = Duration::from_secs(30);
const PROXY_CHAT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_PROXY_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_ASK_TIMEOUT_SECS: u64 = 180;
const DEFAULT_ASK_TIMEOUT_SECS: u64 = 90;

/// Governance agents are internal triad infrastructure and never exposed as user-facing peers.
pub fn is_governance_agent_id(id: &str) -> bool {
    matches!(
        id.trim().to_ascii_lowercase().as_str(),
        "audit-officer"
            | "triad:reviewer"
            | "triad-reviewer"
            | "gate-officer"
            | "triad:guardian"
            | "triad-guardian"
            | "build-officer"
            | "triad:builder"
            | "triad-builder"
    )
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MeshAgentSharePrefs {
    /// Explicit per-agent visibility overrides (`agent_id -> mesh_shared`).
    /// Agents absent from this map default to `true` (shared across same-account devices).
    #[serde(default)]
    pub shared_overrides: HashMap<String, bool>,
}

pub fn load_share_prefs(store: &ConfigStore) -> MeshAgentSharePrefs {
    store
        .load_internal_json::<MeshAgentSharePrefs>(INTERNAL_MESH_AGENT_PREFS_KEY)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub fn save_share_prefs(store: &ConfigStore, prefs: &MeshAgentSharePrefs) -> Result<(), String> {
    store
        .save_internal_json(
            INTERNAL_MESH_AGENT_PREFS_KEY,
            "Per-agent same-account Mesh visibility overrides",
            prefs,
        )
        .map_err(|e| format!("保存智能体 Mesh 共享偏好失败：{e}"))
}

pub fn is_agent_mesh_shared(store: &ConfigStore, agent_id: &str) -> bool {
    if is_governance_agent_id(agent_id) {
        return false;
    }
    let prefs = load_share_prefs(store);
    prefs
        .shared_overrides
        .get(agent_id.trim())
        .copied()
        .unwrap_or(true)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshRemoteAgentCard {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub is_hub: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_device_id: Option<String>,
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshPeerAgentsGroup {
    pub node_id: String,
    pub device_name: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    pub node_online: bool,
    #[serde(default)]
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub fetched_at: String,
    pub agents: Vec<MeshRemoteAgentCard>,
}

/// Cross-device agent call-chain metadata for deterministic cycle & runaway-hop protection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshAgentCallChain {
    pub chain_id: String,
    #[serde(default)]
    pub hop_depth: u32,
    #[serde(default = "default_max_hops")]
    pub max_hops: u32,
    #[serde(default)]
    pub visited_actors: Vec<String>,
}

fn default_max_hops() -> u32 {
    DEFAULT_MAX_HOPS
}

pub fn canonical_mesh_actor(node_id: &str, agent_id: &str) -> String {
    format!("{}:{}", node_id.trim(), agent_id.trim())
}

impl MeshAgentCallChain {
    pub fn fresh(origin_node_id: &str, origin_agent_id: &str, max_hops: Option<u32>) -> Self {
        let cap = max_hops
            .unwrap_or(DEFAULT_MAX_HOPS)
            .clamp(1, HARD_MAX_HOPS);
        Self {
            chain_id: format!("chn_{}", &Uuid::new_v4().simple().to_string()[..12]),
            hop_depth: 0,
            max_hops: cap,
            visited_actors: vec![canonical_mesh_actor(origin_node_id, origin_agent_id)],
        }
    }

    /// Validates that invoking `target_actor` will neither exceed `max_hops` nor revisit an
    /// already-visited actor, returning the advanced chain propagated to the callee.
    pub fn advance(&self, target_actor: &str) -> Result<Self, String> {
        let cap = self.max_hops.clamp(1, HARD_MAX_HOPS);
        if self.hop_depth >= cap {
            return Err(format!(
                "跨机智能体调用已达到最大跳数上限（hop_depth={} / max_hops={}，chain_id={}）",
                self.hop_depth, cap, self.chain_id
            ));
        }
        let target_norm = target_actor.trim().to_owned();
        if self.visited_actors.iter().any(|a| a == &target_norm) {
            return Err(format!(
                "检测到跨机智能体调用循环（目标 `{target_norm}` 已在调用链 {:?} 中，chain_id={}）",
                self.visited_actors, self.chain_id
            ));
        }
        let mut next_visited = self.visited_actors.clone();
        next_visited.push(target_norm);
        Ok(Self {
            chain_id: self.chain_id.clone(),
            hop_depth: self.hop_depth.saturating_add(1),
            max_hops: cap,
            visited_actors: next_visited,
        })
    }
}

#[derive(Clone)]
struct CachedPeerEntry {
    group: MeshPeerAgentsGroup,
    fetched_instant: Instant,
}

/// Shared coordinator for same-account remote agent discovery, direct chat proxy, and
/// loop-protected agent-to-agent calls.
#[derive(Clone)]
pub struct MeshAgentCoordinator {
    mesh: MeshManager,
    #[allow(dead_code)]
    config: ConfigStore,
    #[allow(dead_code)]
    runtime: Runtime,
    #[allow(dead_code)]
    hub_control: HubControlService,
    http: reqwest::Client,
    stream_http: reqwest::Client,
    peer_cache: Arc<RwLock<HashMap<String, CachedPeerEntry>>>,
    /// Tracks incoming cross-device call chains for active `(agent_id, session_id)` runs so
    /// nested `mesh_agent` tool calls automatically inherit hop_depth & visited_actors.
    active_chains: Arc<RwLock<HashMap<(String, String), MeshAgentCallChain>>>,
}

impl MeshAgentCoordinator {
    pub fn new(
        mesh: MeshManager,
        config: ConfigStore,
        runtime: Runtime,
        hub_control: HubControlService,
    ) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(PROXY_JSON_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let stream_http = reqwest::Client::builder()
            .connect_timeout(PROXY_CHAT_CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            mesh,
            config,
            runtime,
            hub_control,
            http,
            stream_http,
            peer_cache: Arc::new(RwLock::new(HashMap::new())),
            active_chains: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn tool_provider(&self) -> Arc<dyn ToolProvider> {
        Arc::new(MeshAgentToolProvider {
            coordinator: self.clone(),
        })
    }

    pub fn active_chain_for(&self, agent_id: &str, session_id: &str) -> Option<MeshAgentCallChain> {
        self.active_chains
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(agent_id.to_owned(), session_id.to_owned()))
            .cloned()
    }

    fn set_active_chain(&self, agent_id: &str, session_id: &str, chain: MeshAgentCallChain) {
        self.active_chains
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert((agent_id.to_owned(), session_id.to_owned()), chain);
    }

    fn clear_active_chain(&self, agent_id: &str, session_id: &str) {
        self.active_chains
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(agent_id.to_owned(), session_id.to_owned()));
    }

    /// Resolves `node_id` and verifies it is an active **same-account** peer (never self, never
    /// cross-account `MeshGroup` / `PeerGrant`).
    pub async fn verify_same_account_peer(&self, node_id: &str) -> Result<NodeSummary, String> {
        let clean = validate_node_id_segment(node_id)?;
        let self_node_id = self.mesh.node_id().await;
        if clean == self_node_id {
            return Err("目标节点不能是本机自身，本机智能体请直接通过本地接口访问".to_owned());
        }
        let nodes = self.mesh.list_nodes().await?;
        let found = nodes
            .into_iter()
            .find(|n| n.node_id == clean)
            .ok_or_else(|| format!("未在 Mesh 节点列表中找到目标设备 `{clean}`"))?;
        if found.relation != PeerRelation::SelfAccount {
            return Err(
                "仅允许直连同账号设备的智能体；跨账号设备请使用 E2EE 协作群进行交流".to_owned(),
            );
        }
        if is_non_workbench_peer(&found) {
            return Err(format!("设备 `{}` 不是完整工作台主机（无智能体服务）", found.name));
        }
        Ok(found)
    }

    /// Concurrently discovers shared agents across all same-account online peers.
    pub async fn discover_peer_agents(&self, force_refresh: bool) -> Vec<MeshPeerAgentsGroup> {
        let self_node_id = self.mesh.node_id().await;
        let nodes = match self.mesh.list_nodes().await {
            Ok(list) => list,
            Err(_) => {
                // Mesh not connected — return empty list (never fabricate peers).
                return Vec::new();
            }
        };

        let same_account_peers: Vec<NodeSummary> = nodes
            .into_iter()
            .filter(|n| {
                n.node_id != self_node_id
                    && n.relation == PeerRelation::SelfAccount
                    && !is_non_workbench_peer(n)
            })
            .collect();

        let futures = same_account_peers.into_iter().map(|peer| {
            let this = self.clone();
            async move { this.fetch_or_cached_peer_agents(peer, force_refresh).await }
        });

        let mut groups: Vec<MeshPeerAgentsGroup> = join_all(futures).await;
        groups.sort_by(|a, b| {
            b.node_online
                .cmp(&a.node_online)
                .then_with(|| a.device_name.to_lowercase().cmp(&b.device_name.to_lowercase()))
        });
        groups
    }

    async fn fetch_or_cached_peer_agents(
        &self,
        peer: NodeSummary,
        force_refresh: bool,
    ) -> MeshPeerAgentsGroup {
        let cached = self
            .peer_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&peer.node_id)
            .cloned();

        if !peer.online {
            if let Some(entry) = cached {
                let mut g = entry.group;
                g.node_online = false;
                g.stale = true;
                g.device_name = peer.name;
                return g;
            }
            return MeshPeerAgentsGroup {
                node_id: peer.node_id,
                device_name: peer.name,
                os: peer.os,
                arch: peer.arch,
                node_online: false,
                stale: false,
                error: None,
                fetched_at: Utc::now().to_rfc3339(),
                agents: Vec::new(),
            };
        }

        if !force_refresh {
            if let Some(entry) = cached.as_ref() {
                if entry.fetched_instant.elapsed() < PEER_CATALOG_TTL && entry.group.error.is_none()
                {
                    return entry.group.clone();
                }
            }
        }

        match self.fetch_peer_agents_live(&peer).await {
            Ok(group) => {
                self.peer_cache
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        peer.node_id.clone(),
                        CachedPeerEntry {
                            group: group.clone(),
                            fetched_instant: Instant::now(),
                        },
                    );
                group
            }
            Err(err) => {
                if let Some(entry) = cached {
                    let mut g = entry.group;
                    g.stale = true;
                    g.error = Some(err);
                    return g;
                }
                MeshPeerAgentsGroup {
                    node_id: peer.node_id,
                    device_name: peer.name,
                    os: peer.os,
                    arch: peer.arch,
                    node_online: peer.online,
                    stale: true,
                    error: Some(err),
                    fetched_at: Utc::now().to_rfc3339(),
                    agents: Vec::new(),
                }
            }
        }
    }

    async fn fetch_peer_agents_live(&self, peer: &NodeSummary) -> Result<MeshPeerAgentsGroup, String> {
        let tunnel = tokio::time::timeout(PEER_FETCH_TIMEOUT, self.mesh.open_tunnel(&peer.node_id))
            .await
            .map_err(|_| "打开对端工作台隧道超时".to_owned())??;
        let url = format!("{}/api/mesh/rpc/agents", tunnel.local_url.trim_end_matches('/'));
        let resp = tokio::time::timeout(
            PEER_FETCH_TIMEOUT,
            self.http.get(&url).header("accept", "application/json").send(),
        )
        .await
        .map_err(|_| "拉取对端智能体列表超时".to_owned())?
        .map_err(|e| format!("拉取对端智能体列表失败：{e}"))?;

        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("读取对端智能体列表失败：{e}"))?;
        if !status.is_success() {
            return Err(format!(
                "对端返回 HTTP {}: {}",
                status.as_u16(),
                extract_error_msg(&text)
            ));
        }

        let payload: Value =
            serde_json::from_str(&text).map_err(|e| format!("解析对端智能体列表失败：{e}"))?;
        let mut agents: Vec<MeshRemoteAgentCard> = payload
            .get("agents")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        // Rewrite avatar_url to point at this host's zero-space-switch avatar proxy so browsers
        // load remote avatars cleanly without needing direct access to the peer's loopback tunnel.
        for card in &mut agents {
            if card.avatar_url.is_some() {
                card.avatar_url = Some(format!(
                    "/api/mesh/agents/{}/{}/avatar",
                    peer.node_id, card.id
                ));
            }
        }
        let device_name = payload
            .get("device_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&peer.name)
            .to_owned();
        let os = payload
            .get("os")
            .and_then(Value::as_str)
            .unwrap_or(&peer.os)
            .to_owned();
        let arch = payload
            .get("arch")
            .and_then(Value::as_str)
            .unwrap_or(&peer.arch)
            .to_owned();

        Ok(MeshPeerAgentsGroup {
            node_id: peer.node_id.clone(),
            device_name,
            os,
            arch,
            node_online: true,
            stale: false,
            error: None,
            fetched_at: Utc::now().to_rfc3339(),
            agents,
        })
    }

    pub async fn call_remote_ask(
        &self,
        node_id: &str,
        agent_id: &str,
        message: &str,
        caller_agent_id: &str,
        caller_session_id: Option<&str>,
        timeout_secs: Option<u64>,
        explicit_chain: Option<MeshAgentCallChain>,
    ) -> Result<Value, String> {
        let peer = self.verify_same_account_peer(node_id).await?;
        validate_id(agent_id).map_err(|e| e.to_string())?;
        let clean_msg = message.trim();
        if clean_msg.is_empty() {
            return Err("message 不能为空".to_owned());
        }

        let self_node_id = self.mesh.node_id().await;
        let base_chain = explicit_chain
            .or_else(|| {
                caller_session_id
                    .and_then(|sid| self.active_chain_for(caller_agent_id, sid))
            })
            .unwrap_or_else(|| MeshAgentCallChain::fresh(&self_node_id, caller_agent_id, None));

        // Pre-flight cycle check on caller side before opening a tunnel.
        let target_actor = canonical_mesh_actor(&peer.node_id, agent_id);
        let _ = base_chain.advance(&target_actor)?;

        let tunnel = self.mesh.open_tunnel(&peer.node_id).await?;
        let url = format!(
            "{}/api/mesh/rpc/agents/{}/ask",
            tunnel.local_url.trim_end_matches('/'),
            agent_id
        );
        let eff_timeout = timeout_secs
            .unwrap_or(DEFAULT_ASK_TIMEOUT_SECS)
            .clamp(5, MAX_ASK_TIMEOUT_SECS);
        let body = json!({
            "message": clean_msg,
            "caller_agent_id": caller_agent_id,
            "timeout_secs": eff_timeout,
            "chain": base_chain,
        });
        let resp = self
            .stream_http
            .post(&url)
            .json(&body)
            .timeout(Duration::from_secs(eff_timeout + 10))
            .send()
            .await
            .map_err(|e| format!("向对端 `{}` 发起智能体问答失败：{e}", peer.name))?;
        parse_remote_json_response(resp).await
    }

    pub async fn call_remote_delegate(
        &self,
        node_id: &str,
        agent_id: &str,
        title: &str,
        goal: &str,
        context: Option<Value>,
        priority: Option<i64>,
        caller_agent_id: &str,
        caller_session_id: Option<&str>,
        explicit_chain: Option<MeshAgentCallChain>,
    ) -> Result<Value, String> {
        let peer = self.verify_same_account_peer(node_id).await?;
        validate_id(agent_id).map_err(|e| e.to_string())?;
        if title.trim().is_empty() || goal.trim().is_empty() {
            return Err("delegate 需要非空的 title 和 goal".to_owned());
        }

        let self_node_id = self.mesh.node_id().await;
        let base_chain = explicit_chain
            .or_else(|| {
                caller_session_id
                    .and_then(|sid| self.active_chain_for(caller_agent_id, sid))
            })
            .unwrap_or_else(|| MeshAgentCallChain::fresh(&self_node_id, caller_agent_id, None));

        let target_actor = canonical_mesh_actor(&peer.node_id, agent_id);
        let _ = base_chain.advance(&target_actor)?;

        let tunnel = self.mesh.open_tunnel(&peer.node_id).await?;
        let url = format!(
            "{}/api/mesh/rpc/agents/{}/delegate",
            tunnel.local_url.trim_end_matches('/'),
            agent_id
        );
        let body = json!({
            "title": title.trim(),
            "goal": goal.trim(),
            "context": context,
            "priority": priority,
            "caller_agent_id": caller_agent_id,
            "chain": base_chain,
        });
        let resp = self
            .http
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("向对端 `{}` 委派任务失败：{e}", peer.name))?;
        parse_remote_json_response(resp).await
    }

    pub async fn call_remote_delegate_status(
        &self,
        node_id: &str,
        agent_id: &str,
        directive_id: &str,
    ) -> Result<Value, String> {
        let peer = self.verify_same_account_peer(node_id).await?;
        validate_id(agent_id).map_err(|e| e.to_string())?;
        let clean_did = validate_node_id_segment(directive_id)?;
        let tunnel = self.mesh.open_tunnel(&peer.node_id).await?;
        let url = format!(
            "{}/api/mesh/rpc/agents/{}/delegate/{}",
            tunnel.local_url.trim_end_matches('/'),
            agent_id,
            clean_did
        );
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("查询对端任务进度失败：{e}"))?;
        parse_remote_json_response(resp).await
    }

    pub async fn call_remote_delegate_stop(
        &self,
        node_id: &str,
        agent_id: &str,
        directive_id: &str,
        reason: Option<&str>,
    ) -> Result<Value, String> {
        let peer = self.verify_same_account_peer(node_id).await?;
        validate_id(agent_id).map_err(|e| e.to_string())?;
        let clean_did = validate_node_id_segment(directive_id)?;
        let tunnel = self.mesh.open_tunnel(&peer.node_id).await?;
        let url = format!(
            "{}/api/mesh/rpc/agents/{}/delegate/{}/stop",
            tunnel.local_url.trim_end_matches('/'),
            agent_id,
            clean_did
        );
        let resp = self
            .http
            .post(&url)
            .json(&json!({ "reason": reason.unwrap_or("stopped by remote mesh peer") }))
            .send()
            .await
            .map_err(|e| format!("停止对端委派任务失败：{e}"))?;
        parse_remote_json_response(resp).await
    }
}

fn validate_node_id_segment(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed == "."
        || trimmed == ".."
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err("无效的节点或标识符".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn extract_error_msg(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("message")
                .or_else(|| v.get("error"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| body.chars().take(240).collect())
}

async fn parse_remote_json_response(resp: reqwest::Response) -> Result<Value, String> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("读取对端响应失败：{e}"))?;
    if !status.is_success() {
        return Err(format!(
            "对端返回 HTTP {}: {}",
            status.as_u16(),
            extract_error_msg(&text)
        ));
    }
    serde_json::from_str::<Value>(&text).map_err(|e| format!("解析对端响应失败：{e}"))
}

fn build_local_agent_card(state: &AppState, agent: &AgentConfig) -> MeshRemoteAgentCard {
    let busy = state.runtime.is_agent_active(&agent.id);
    MeshRemoteAgentCard {
        id: agent.id.clone(),
        name: agent.name.clone(),
        nickname: agent.nickname.clone(),
        description: agent.description.clone(),
        category: agent.effective_category(),
        is_hub: agent.is_hub,
        avatar_url: agent_avatar_url(state, &agent.id),
        workspace: agent.workspace.clone(),
        bound_device_id: agent.device_id.clone(),
        engine: agent.engine.as_spec(),
        busy,
        status: if busy { "running" } else { "idle" }.to_owned(),
        updated_at: agent.updated_at.to_rfc3339(),
    }
}

// ============================================================================
// Remote Same-Account RPC Handlers (`/api/mesh/rpc/agents*`)
// ============================================================================

/// `GET /api/mesh/rpc/agents` — strictly same-account Mesh peers only.
pub async fn rpc_list_agents(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if is_same_account_mesh_peer(req.extensions()).is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许同账号 Astmora Mesh 设备发现本机智能体；跨账号设备请通过 E2EE 协作群交流",
        ));
    }
    let agents = state
        .runtime
        .agents()
        .list()
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let cards: Vec<MeshRemoteAgentCard> = agents
        .iter()
        .filter(|a| is_agent_mesh_shared(&state.config, &a.id))
        .map(|a| build_local_agent_card(&state, a))
        .collect();
    Ok(Json(json!({
        "ok": true,
        "node_id": mesh.node_id().await,
        "device_name": mesh.device_name().await,
        "os": astmora_control::host_platform(),
        "arch": std::env::consts::ARCH,
        "agents": cards,
    })))
}

#[derive(Debug, Deserialize)]
pub struct MeshAgentAskBody {
    pub message: String,
    #[serde(default)]
    pub caller_agent_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub chain: Option<MeshAgentCallChain>,
}

/// `POST /api/mesh/rpc/agents/{agent_id}/ask` — strictly same-account, loop-fused isolated Q&A.
pub async fn rpc_ask_agent(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path(agent_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let Some(peer_ctx) = is_same_account_mesh_peer(req.extensions()) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许同账号 Astmora Mesh 设备向本机智能体发起直连问答",
        ));
    };
    validate_id(&agent_id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    if !is_agent_mesh_shared(&state.config, &agent_id) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!("智能体 `{agent_id}` 未开启同账号 Mesh 共享"),
        ));
    }
    // Verify agent exists before allocating session.
    let _ = state
        .runtime
        .agents()
        .get(&agent_id)
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, format!("智能体 `{agent_id}` 不存在")))?;

    let bytes = axum::body::to_bytes(req.into_body(), 2 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败：{e}")))?;
    let body: MeshAgentAskBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;
    let msg = body.message.trim();
    if msg.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "message 不能为空"));
    }

    let self_node_id = mesh.node_id().await;
    let self_actor = canonical_mesh_actor(&self_node_id, &agent_id);
    let incoming_chain = body.chain.unwrap_or_else(|| {
        MeshAgentCallChain::fresh(
            &peer_ctx.remote_node_id,
            body.caller_agent_id.as_deref().unwrap_or("remote-user"),
            None,
        )
    });
    let next_chain = incoming_chain
        .advance(&self_actor)
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;

    let session_id = format!(
        "mesh-ask-{}",
        next_chain
            .chain_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(24)
            .collect::<String>()
    );
    let prompt = format!(
        "[同账号跨机问答 · 来源节点 `{}` / 调用方 `{}` / 调用链 `{}` hop {}/{}]\n{}",
        peer_ctx.remote_node_id,
        body.caller_agent_id.as_deref().unwrap_or("remote-agent"),
        next_chain.chain_id,
        next_chain.hop_depth,
        next_chain.max_hops,
        msg
    );

    coord.set_active_chain(&agent_id, &session_id, next_chain.clone());
    let timeout_secs = body
        .timeout_secs
        .unwrap_or(DEFAULT_ASK_TIMEOUT_SECS)
        .clamp(5, MAX_ASK_TIMEOUT_SECS);
    let turn_fut = state.runtime.run_turn(
        TurnRequest {
            agent_id: agent_id.clone(),
            session_id: session_id.clone(),
            message: prompt,
            images: Vec::new(),
            model_override: body.model,
        },
        None,
    );
    let outcome = tokio::time::timeout(Duration::from_secs(timeout_secs), turn_fut).await;
    coord.clear_active_chain(&agent_id, &session_id);

    match outcome {
        Ok(Ok(turn)) => Ok(Json(json!({
            "ok": true,
            "node_id": self_node_id,
            "agent_id": agent_id,
            "session_id": turn.session_id,
            "content": turn.content,
            "chain": next_chain,
        }))),
        Ok(Err(err)) => {
            let already_gone = matches!(
                &err,
                astmora_core::domain::DomainError::SessionNotFound { .. }
            ) || format!("{err}").contains("session not found");
            let reason = if already_gone {
                // Legacy failure mode: the one-shot `mesh-ask-*` session was not
                // pre-materialized before run_turn. Now auto-created, but keep an
                // actionable hint in case a peer/downgrade path hits it again.
                format!("同步问答会话不可用（mesh-ask 一次性会话未建立，请改用 delegate 后台委派）：{err}")
            } else {
                format!("智能体执行失败：{err}")
            };
            Err(ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, reason))
        }
        Err(_) => {
            let _ = state.runtime.stop(&agent_id, &session_id);
            Err(ApiError::new(
                StatusCode::GATEWAY_TIMEOUT,
                format!("跨机问答超过 {timeout_secs}s 超时，建议改用异步 delegate 委派"),
            ))
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct MeshAgentDelegateBody {
    pub title: String,
    pub goal: String,
    #[serde(default)]
    pub context: Option<Value>,
    #[serde(default)]
    pub priority: Option<i64>,
    #[serde(default)]
    pub caller_agent_id: Option<String>,
    #[serde(default)]
    pub chain: Option<MeshAgentCallChain>,
}

/// `POST /api/mesh/rpc/agents/{agent_id}/delegate` — strictly same-account, enqueues into `brain-ops`.
pub async fn rpc_delegate_agent(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    Extension(hub_control): Extension<HubControlService>,
    Path(agent_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let Some(peer_ctx) = is_same_account_mesh_peer(req.extensions()) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许同账号 Astmora Mesh 设备向本机智能体委派后台任务",
        ));
    };
    validate_id(&agent_id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    if !is_agent_mesh_shared(&state.config, &agent_id) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!("智能体 `{agent_id}` 未开启同账号 Mesh 共享"),
        ));
    }
    let _ = state
        .runtime
        .agents()
        .get(&agent_id)
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, format!("智能体 `{agent_id}` 不存在")))?;

    let bytes = axum::body::to_bytes(req.into_body(), 2 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败：{e}")))?;
    let body: MeshAgentDelegateBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;
    if body.title.trim().is_empty() || body.goal.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "title 和 goal 不能为空",
        ));
    }

    let self_node_id = mesh.node_id().await;
    let self_actor = canonical_mesh_actor(&self_node_id, &agent_id);
    let incoming_chain = body.chain.unwrap_or_else(|| {
        MeshAgentCallChain::fresh(
            &peer_ctx.remote_node_id,
            body.caller_agent_id.as_deref().unwrap_or("remote-agent"),
            None,
        )
    });
    let next_chain = incoming_chain
        .advance(&self_actor)
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;

    let mut ctx_obj = match body.context {
        Some(Value::Object(map)) => map,
        Some(other) => {
            let mut m = serde_json::Map::new();
            m.insert("payload".to_owned(), other);
            m
        }
        None => serde_json::Map::new(),
    };
    ctx_obj.insert("_mesh_call_chain".to_owned(), json!(next_chain));
    ctx_obj.insert(
        "_mesh_caller".to_owned(),
        json!({
            "node_id": peer_ctx.remote_node_id,
            "agent_id": body.caller_agent_id.as_deref().unwrap_or("remote-agent"),
        }),
    );

    let directive = hub_control
        .dispatch_directive(CreateDirectiveInput {
            agent_id: Some(agent_id.clone()),
            target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            title: body.title.trim().to_owned(),
            goal: body.goal.trim().to_owned(),
            context: Some(Value::Object(ctx_obj)),
            priority: body.priority,
            source: Some("mesh_delegate".to_owned()),
        })
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;

    Ok(Json(json!({
        "ok": true,
        "queued": true,
        "node_id": self_node_id,
        "agent_id": agent_id,
        "directive": directive,
        "chain": next_chain,
    })))
}

/// `GET /api/mesh/rpc/agents/{agent_id}/delegate/{directive_id}`
pub async fn rpc_delegate_status(
    Extension(hub_control): Extension<HubControlService>,
    Path((agent_id, directive_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if is_same_account_mesh_peer(req.extensions()).is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许同账号 Astmora Mesh 设备查询委派状态",
        ));
    }
    validate_id(&agent_id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let rec = hub_control
        .directives()
        .get_directive(directive_id.trim())
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "委派指令不存在"))?;
    if rec.agent_id != agent_id {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "委派指令不属于该智能体"));
    }
    Ok(Json(json!({ "ok": true, "directive": rec })))
}

#[derive(Debug, Default, Deserialize)]
pub struct MeshAgentDelegateStopBody {
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /api/mesh/rpc/agents/{agent_id}/delegate/{directive_id}/stop`
pub async fn rpc_delegate_stop(
    Extension(hub_control): Extension<HubControlService>,
    Path((agent_id, directive_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if is_same_account_mesh_peer(req.extensions()).is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许同账号 Astmora Mesh 设备取消委派任务",
        ));
    }
    validate_id(&agent_id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let existing = hub_control
        .directives()
        .get_directive(directive_id.trim())
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "委派指令不存在"))?;
    if existing.agent_id != agent_id {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "委派指令不属于该智能体"));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .unwrap_or_default();
    let body: MeshAgentDelegateStopBody = serde_json::from_slice(&bytes).unwrap_or_default();
    let reason = body
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("stopped by remote same-account peer");
    let rec = hub_control
        .cancel_directive(directive_id.trim(), reason)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "directive": rec })))
}

// ============================================================================
// Local Aggregator & Zero-Space-Switch Direct Chat Proxy (`/api/mesh/agents*`)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct ListMeshAgentsQuery {
    #[serde(default)]
    pub refresh: Option<bool>,
}

/// `GET /api/mesh/agents` — aggregates remote same-account devices' agents plus local share prefs.
pub async fn list_mesh_agents(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    Extension(coord): Extension<MeshAgentCoordinator>,
    Query(query): Query<ListMeshAgentsQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、同账号接入端或可信 Web 会话查询同账号组内智能体",
        ));
    }
    let peers = coord
        .discover_peer_agents(query.refresh.unwrap_or(false))
        .await;
    let prefs = load_share_prefs(&state.config);
    let local_agents = state.runtime.agents().list().unwrap_or_default();
    let mut local_sharing: HashMap<String, bool> = HashMap::new();
    for a in &local_agents {
        if !is_governance_agent_id(&a.id) {
            local_sharing.insert(
                a.id.clone(),
                prefs.shared_overrides.get(&a.id).copied().unwrap_or(true),
            );
        }
    }
    Ok(Json(json!({
        "ok": true,
        "self_node_id": mesh.node_id().await,
        "self_device_name": mesh.device_name().await,
        "local_sharing": local_sharing,
        "peers": peers,
    })))
}

#[derive(Debug, Deserialize)]
pub struct UpdateSelfAgentMeshShareBody {
    pub mesh_shared: bool,
}

/// `PATCH /api/mesh/agents/self/{agent_id}` — toggle whether a local agent is visible to same-account peers.
pub async fn update_self_agent_mesh_share(
    State(state): State<AppState>,
    groups: Option<Extension<crate::groups::GroupManager>>,
    Path(agent_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号接入端修改智能体组内共享开关",
        ));
    }
    validate_id(&agent_id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let _ = state
        .runtime
        .agents()
        .get(&agent_id)
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, format!("智能体 `{agent_id}` 不存在")))?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败：{e}")))?;
    let body: UpdateSelfAgentMeshShareBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;

    let mut prefs = load_share_prefs(&state.config);
    prefs.shared_overrides.insert(agent_id.clone(), body.mesh_shared);
    save_share_prefs(&state.config, &prefs)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if let Some(Extension(groups)) = groups {
        groups.spawn_account_mesh_all_reconcile(true);
    }

    Ok(Json(json!({
        "ok": true,
        "agent_id": agent_id,
        "mesh_shared": body.mesh_shared,
    })))
}

async fn open_same_account_proxy_url(
    coord: &MeshAgentCoordinator,
    node_id: &str,
    agent_id: &str,
    suffix: &str,
    query: Option<&str>,
) -> Result<String, ApiError> {
    let peer = coord
        .verify_same_account_peer(node_id)
        .await
        .map_err(|e| ApiError::new(StatusCode::FORBIDDEN, e))?;
    validate_id(agent_id).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let tunnel = coord
        .mesh
        .open_tunnel(&peer.node_id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    let mut url = format!(
        "{}/api/agent/{}{}",
        tunnel.local_url.trim_end_matches('/'),
        agent_id,
        suffix
    );
    if let Some(q) = query.filter(|s| !s.is_empty()) {
        url.push('?');
        url.push_str(q);
    }
    Ok(url)
}

async fn forward_json_proxy(
    coord: &MeshAgentCoordinator,
    method: reqwest::Method,
    target_url: String,
    req_body: Option<Vec<u8>>,
    origin_headers: &axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    let mut builder = coord.http.request(method, &target_url);
    if let Some(ct) = origin_headers.get(header::CONTENT_TYPE) {
        if let Ok(s) = ct.to_str() {
            builder = builder.header(header::CONTENT_TYPE, s);
        }
    }
    for hdr in [
        "x-astmora-origin-device-id",
        "x-astmora-origin-device-name",
        "x-astmora-origin-platform",
    ] {
        if let Some(val) = origin_headers.get(hdr).and_then(|v| v.to_str().ok()) {
            builder = builder.header(hdr, val);
        }
    }
    if let Some(bytes) = req_body {
        builder = builder.body(bytes);
    }
    let upstream = builder
        .send()
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("代理请求对端智能体失败：{e}")))?;
    let status = StatusCode::from_u16(upstream.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/json"));
    let body_bytes = upstream
        .bytes()
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("读取对端响应失败：{e}")))?;

    let mut resp = Response::new(Body::from(body_bytes));
    *resp.status_mut() = status;
    resp.headers_mut().insert(header::CONTENT_TYPE, content_type);
    Ok(resp)
}

/// `GET / POST /api/mesh/agents/{node_id}/{agent_id}/sessions`
pub async fn proxy_remote_agent_sessions(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权访问远端智能体会话"));
    }
    let method = if req.method() == axum::http::Method::POST {
        reqwest::Method::POST
    } else {
        reqwest::Method::GET
    };
    let query = req.uri().query().map(ToOwned::to_owned);
    let headers = req.headers().clone();
    let body = if method == reqwest::Method::POST {
        Some(
            axum::body::to_bytes(req.into_body(), MAX_PROXY_BODY_BYTES)
                .await
                .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求失败：{e}")))?
                .to_vec(),
        )
    } else {
        None
    };
    let url = open_same_account_proxy_url(&coord, &node_id, &agent_id, "/sessions", query.as_deref())
        .await?;
    forward_json_proxy(&coord, method, url, body, &headers).await
}

/// `GET /api/mesh/agents/{node_id}/{agent_id}/sessions/{session_id}/context`
pub async fn proxy_remote_agent_session_context(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id, session_id)): Path<(String, String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权访问远端智能体上下文"));
    }
    let clean_sid = validate_node_id_segment(&session_id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let query = req.uri().query().map(ToOwned::to_owned);
    let headers = req.headers().clone();
    let suffix = format!("/sessions/{clean_sid}/context");
    let url = open_same_account_proxy_url(&coord, &node_id, &agent_id, &suffix, query.as_deref())
        .await?;
    forward_json_proxy(&coord, reqwest::Method::GET, url, None, &headers).await
}

/// `GET /api/mesh/agents/{node_id}/{agent_id}/sessions/{session_id}/stream` — zero-buffering SSE
/// proxy to attach to an already-running remote turn (`RunReplayHub` replay + live tail).
pub async fn proxy_remote_agent_session_stream(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id, session_id)): Path<(String, String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权订阅远端智能体实时流"));
    }
    let clean_sid = validate_node_id_segment(&session_id)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let query = req.uri().query().map(ToOwned::to_owned);
    let headers = req.headers().clone();
    let suffix = format!("/sessions/{clean_sid}/stream");
    let url = open_same_account_proxy_url(&coord, &node_id, &agent_id, &suffix, query.as_deref())
        .await?;

    let mut builder = coord
        .stream_http
        .get(&url)
        .header(header::ACCEPT, "text/event-stream");
    for hdr in [
        "x-astmora-origin-device-id",
        "x-astmora-origin-device-name",
        "x-astmora-origin-platform",
    ] {
        if let Some(val) = headers.get(hdr).and_then(|v| v.to_str().ok()) {
            builder = builder.header(hdr, val);
        }
    }
    let upstream = builder
        .send()
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("连接对端智能体会话流失败：{e}")))?;

    let status = StatusCode::from_u16(upstream.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("text/event-stream"));

    if !status.is_success() {
        let err_bytes = upstream.bytes().await.unwrap_or_default();
        let mut resp = Response::new(Body::from(err_bytes));
        *resp.status_mut() = status;
        resp.headers_mut().insert(header::CONTENT_TYPE, content_type);
        return Ok(resp);
    }

    let stream = upstream
        .bytes_stream()
        .map(|chunk| chunk.map_err(|e| std::io::Error::other(e.to_string())));
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = status;
    resp.headers_mut().insert(header::CONTENT_TYPE, content_type);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(resp)
}

/// `GET /api/mesh/agents/{node_id}/{agent_id}/history`
pub async fn proxy_remote_agent_history(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权访问远端智能体历史"));
    }
    let query = req.uri().query().map(ToOwned::to_owned);
    let headers = req.headers().clone();
    let url = open_same_account_proxy_url(&coord, &node_id, &agent_id, "/history", query.as_deref())
        .await?;
    forward_json_proxy(&coord, reqwest::Method::GET, url, None, &headers).await
}

/// `POST /api/mesh/agents/{node_id}/{agent_id}/chat` — zero-buffering SSE proxy to remote agent.
pub async fn proxy_remote_agent_chat_sse(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权与远端智能体对话"));
    }
    let headers = req.headers().clone();
    let body_bytes = axum::body::to_bytes(req.into_body(), MAX_PROXY_BODY_BYTES)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取聊天请求失败：{e}")))?;
    let url = open_same_account_proxy_url(&coord, &node_id, &agent_id, "/chat", None).await?;

    let mut builder = coord
        .stream_http
        .post(&url)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "text/event-stream");
    for hdr in [
        "x-astmora-origin-device-id",
        "x-astmora-origin-device-name",
        "x-astmora-origin-platform",
    ] {
        if let Some(val) = headers.get(hdr).and_then(|v| v.to_str().ok()) {
            builder = builder.header(hdr, val);
        }
    }
    let upstream = builder
        .body(body_bytes.to_vec())
        .send()
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("连接对端智能体流失败：{e}")))?;

    let status = StatusCode::from_u16(upstream.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("text/event-stream"));

    if !status.is_success() {
        let err_bytes = upstream.bytes().await.unwrap_or_default();
        let mut resp = Response::new(Body::from(err_bytes));
        *resp.status_mut() = status;
        resp.headers_mut().insert(header::CONTENT_TYPE, content_type);
        return Ok(resp);
    }

    let stream = upstream
        .bytes_stream()
        .map(|chunk| chunk.map_err(|e| std::io::Error::other(e.to_string())));
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = status;
    resp.headers_mut().insert(header::CONTENT_TYPE, content_type);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(resp)
}

/// `POST /api/mesh/agents/{node_id}/{agent_id}/steer`
pub async fn proxy_remote_agent_steer(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权插话远端智能体"));
    }
    let headers = req.headers().clone();
    let body = axum::body::to_bytes(req.into_body(), MAX_PROXY_BODY_BYTES)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求失败：{e}")))?
        .to_vec();
    let url = open_same_account_proxy_url(&coord, &node_id, &agent_id, "/steer", None).await?;
    forward_json_proxy(&coord, reqwest::Method::POST, url, Some(body), &headers).await
}

/// `POST /api/mesh/agents/{node_id}/{agent_id}/stop`
pub async fn proxy_remote_agent_stop(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权停止远端智能体"));
    }
    let headers = req.headers().clone();
    let body = axum::body::to_bytes(req.into_body(), 256 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求失败：{e}")))?
        .to_vec();
    let url = open_same_account_proxy_url(&coord, &node_id, &agent_id, "/stop", None).await?;
    forward_json_proxy(&coord, reqwest::Method::POST, url, Some(body), &headers).await
}

/// `GET /api/mesh/agents/{node_id}/{agent_id}/avatar`
pub async fn proxy_remote_agent_avatar(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权读取远端智能体头像"));
    }
    let query = req.uri().query().map(ToOwned::to_owned);
    let headers = req.headers().clone();
    let url = open_same_account_proxy_url(&coord, &node_id, &agent_id, "/avatar", query.as_deref())
        .await?;
    forward_json_proxy(&coord, reqwest::Method::GET, url, None, &headers).await
}

/// `POST /api/mesh/agents/{node_id}/{agent_id}/ask` (local UI/API wrapper)
pub async fn local_ask_remote_agent(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权发起跨机智能体问答"));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 2 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求失败：{e}")))?;
    let body: MeshAgentAskBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;
    let val = coord
        .call_remote_ask(
            &node_id,
            &agent_id,
            &body.message,
            body.caller_agent_id.as_deref().unwrap_or("local-ui"),
            None,
            body.timeout_secs,
            body.chain,
        )
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(val))
}

/// `POST /api/mesh/agents/{node_id}/{agent_id}/delegate` (local UI/API wrapper)
pub async fn local_delegate_remote_agent(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权发起跨机智能体委派"));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 2 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求失败：{e}")))?;
    let body: MeshAgentDelegateBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;
    let val = coord
        .call_remote_delegate(
            &node_id,
            &agent_id,
            &body.title,
            &body.goal,
            body.context,
            body.priority,
            body.caller_agent_id.as_deref().unwrap_or("local-ui"),
            None,
            body.chain,
        )
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(val))
}

/// `GET /api/mesh/agents/{node_id}/{agent_id}/delegate/{directive_id}`
pub async fn local_delegate_remote_status(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id, directive_id)): Path<(String, String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权查询远端委派状态"));
    }
    let val = coord
        .call_remote_delegate_status(&node_id, &agent_id, &directive_id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(val))
}

/// `POST /api/mesh/agents/{node_id}/{agent_id}/delegate/{directive_id}/stop`
pub async fn local_delegate_remote_stop(
    Extension(coord): Extension<MeshAgentCoordinator>,
    Path((node_id, agent_id, directive_id)): Path<(String, String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "无权停止远端委派任务"));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .unwrap_or_default();
    let body: MeshAgentDelegateStopBody = serde_json::from_slice(&bytes).unwrap_or_default();
    let val = coord
        .call_remote_delegate_stop(&node_id, &agent_id, &directive_id, body.reason.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(val))
}

// ============================================================================
// Runtime ToolProvider (`mesh_agent`)
// ============================================================================

struct MeshAgentToolProvider {
    coordinator: MeshAgentCoordinator,
}

fn def_mesh_agent_tool() -> ToolDefinition {
    ToolDefinition {
        name: MESH_AGENT_TOOL_NAME.to_owned(),
        description: "发现并与同账号 Astmora Mesh 组网内其他在线设备上的智能体直接互通协作（不同账号仍走 E2EE 协作群）。支持 list（列出所有同账号在线设备及共享智能体）、ask（同步轻量向对端智能体提问，不污染对端主窗口）、delegate（将耗时/复杂任务异步委派到对端目标智能体的后脑队列 brain-ops）、status（查询委派进度与结果）、stop（取消委派）。内置调用链跳数与防环熔断。".to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "ask", "delegate", "status", "stop"],
                    "description": "操作类型：list | ask | delegate | status | stop"
                },
                "refresh": {
                    "type": "boolean",
                    "description": "action=list 时是否跳过 15s 缓存强制刷新"
                },
                "node_id": {
                    "type": "string",
                    "description": "目标同账号设备的 node_id（action=ask|delegate|status|stop 时均必填，可先通过 action=list 获取）"
                },
                "agent_id": {
                    "type": "string",
                    "description": "目标设备上的智能体 ID，如 intelligence-hub 或专职专家 ID（action=ask|delegate|status|stop 时均必填，可先通过 action=list 查看对端共享智能体）"
                },
                "message": {
                    "type": "string",
                    "description": "action=ask 时发送给对端智能体的问题或请求"
                },
                "title": {
                    "type": "string",
                    "description": "action=delegate 时的简短任务标题"
                },
                "goal": {
                    "type": "string",
                    "description": "action=delegate 时明确自包含的执行目标"
                },
                "context": {
                    "type": "object",
                    "description": "action=delegate 时的可选补充上下文 JSON"
                },
                "priority": {
                    "type": "integer",
                    "description": "action=delegate 时的优先级 0..=100（默认 50）"
                },
                "timeout_secs": {
                    "type": "integer",
                    "description": "action=ask 时的超时秒数（5..=180，默认 90）"
                },
                "directive_id": {
                    "type": "string",
                    "description": "action=status|stop 时的远端委派指令 ID（与 node_id、agent_id 一起必填，三者缺一即拒）"
                },
                "reason": {
                    "type": "string",
                    "description": "action=stop 时的取消原因"
                }
            },
            "required": ["action"]
        }),
    }
}

#[async_trait]
impl ToolProvider for MeshAgentToolProvider {
    fn id(&self) -> &str {
        MESH_AGENT_TOOL_PROVIDER_ID
    }

    fn tools_for_session(&self, _agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        match kind {
            SessionKind::Main | SessionKind::Background | SessionKind::Fork => {
                vec![def_mesh_agent_tool()]
            }
            SessionKind::Compact | SessionKind::Review => Vec::new(),
        }
    }

    fn hub_tool_scope(&self, name: &str) -> Option<HubToolScope> {
        if name == MESH_AGENT_TOOL_NAME {
            Some(
                HubToolScope::MAIN_DECISION
                    | HubToolScope::OPS_BRAIN
                    | HubToolScope::FORK_RESEARCH
                    | HubToolScope::FORK_ACTION
                    | HubToolScope::FORK_GENERAL,
            )
        } else {
            None
        }
    }

    fn tool_activation_policy(
        &self,
        name: &str,
        _agent: &AgentConfig,
        _session: &crate::domain::HotSession,
    ) -> Option<ToolActivationPolicy> {
        if name == MESH_AGENT_TOOL_NAME {
            Some(ToolActivationPolicy::DeferredGroup {
                group: "orchestration",
                network_gated: true,
            })
        } else {
            None
        }
    }

    fn requires_network(&self, name: &str) -> bool {
        name == MESH_AGENT_TOOL_NAME
    }

    fn classify_safety(&self, name: &str, arguments: &Value) -> ToolSafetyClass {
        if name != MESH_AGENT_TOOL_NAME {
            return ToolSafetyClass::ExclusiveSerial;
        }
        match arguments.get("action").and_then(Value::as_str) {
            Some("list" | "status") => ToolSafetyClass::ReadOnlySpeculative,
            _ => ToolSafetyClass::ExclusiveSerial,
        }
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        if name != MESH_AGENT_TOOL_NAME {
            return None;
        }
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("list")
            .trim()
            .to_ascii_lowercase();

        let res: Result<Value, String> = match action.as_str() {
            "list" => {
                let refresh = arguments
                    .get("refresh")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let peers = self.coordinator.discover_peer_agents(refresh).await;
                Ok(json!({
                    "ok": true,
                    "self_node_id": self.coordinator.mesh.node_id().await,
                    "peers": peers,
                }))
            }
            "ask" => {
                let Some(node_id) = arguments.get("node_id").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err("ask 缺少 node_id"));
                };
                let Some(agent_id) = arguments.get("agent_id").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err("ask 缺少 agent_id"));
                };
                let Some(message) = arguments.get("message").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err("ask 缺少 message"));
                };
                let timeout_secs = arguments.get("timeout_secs").and_then(Value::as_u64);
                self.coordinator
                    .call_remote_ask(
                        node_id,
                        agent_id,
                        message,
                        &ctx.agent.id,
                        Some(&ctx.session_id),
                        timeout_secs,
                        None,
                    )
                    .await
            }
            "delegate" => {
                let Some(node_id) = arguments.get("node_id").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err("delegate 缺少 node_id"));
                };
                let Some(agent_id) = arguments.get("agent_id").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err("delegate 缺少 agent_id"));
                };
                let Some(title) = arguments.get("title").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err("delegate 缺少 title"));
                };
                let Some(goal) = arguments.get("goal").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err("delegate 缺少 goal"));
                };
                let context = arguments.get("context").cloned();
                let priority = arguments.get("priority").and_then(Value::as_i64);
                self.coordinator
                    .call_remote_delegate(
                        node_id,
                        agent_id,
                        title,
                        goal,
                        context,
                        priority,
                        &ctx.agent.id,
                        Some(&ctx.session_id),
                        None,
                    )
                    .await
            }
            "status" => {
                let Some(node_id) = arguments.get("node_id").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err(
                        "status 需要 node_id + agent_id + directive_id 三参（可先 action=list 获取 node_id 与对端智能体）",
                    ));
                };
                let Some(agent_id) = arguments.get("agent_id").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err(
                        "status 需要 node_id + agent_id + directive_id 三参（可先 action=list 获取 node_id 与对端智能体）",
                    ));
                };
                let Some(directive_id) = arguments.get("directive_id").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err(
                        "status 需要 node_id + agent_id + directive_id 三参（可先 action=list 获取 node_id 与对端智能体）",
                    ));
                };
                self.coordinator
                    .call_remote_delegate_status(node_id, agent_id, directive_id)
                    .await
            }
            "stop" => {
                let Some(node_id) = arguments.get("node_id").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err(
                        "stop 需要 node_id + agent_id + directive_id 三参（可先 action=list 获取 node_id 与对端智能体）",
                    ));
                };
                let Some(agent_id) = arguments.get("agent_id").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err(
                        "stop 需要 node_id + agent_id + directive_id 三参（可先 action=list 获取 node_id 与对端智能体）",
                    ));
                };
                let Some(directive_id) = arguments.get("directive_id").and_then(Value::as_str) else {
                    return Some(ToolExecutionOutput::err(
                        "stop 需要 node_id + agent_id + directive_id 三参（可先 action=list 获取 node_id 与对端智能体）",
                    ));
                };
                let reason = arguments.get("reason").and_then(Value::as_str);
                self.coordinator
                    .call_remote_delegate_stop(node_id, agent_id, directive_id, reason)
                    .await
            }
            other => Err(format!(
                "未知的 mesh_agent action `{other}`（支持 list|ask|delegate|status|stop）"
            )),
        };

        Some(match res {
            Ok(val) => ToolExecutionOutput::ok_json(val),
            Err(err) => ToolExecutionOutput::err(err),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::MeshPeerContext;
    use axum::http::Extensions;

    #[test]
    fn call_chain_detects_cycles_and_hop_limit() {
        let c0 = MeshAgentCallChain::fresh("nodeA", "hub", Some(3));
        assert_eq!(c0.hop_depth, 0);
        assert_eq!(c0.visited_actors, vec!["nodeA:hub"]);

        let c1 = c0.advance("nodeB:erp").expect("hop 1 ok");
        assert_eq!(c1.hop_depth, 1);

        // Returning to nodeA:hub must trigger cycle fuse immediately.
        let cycle_err = c1.advance("nodeA:hub").expect_err("must reject cycle");
        assert!(cycle_err.contains("循环"));

        let c2 = c1.advance("nodeC:ops").expect("hop 2 ok");
        let c3 = c2.advance("nodeD:qa").expect("hop 3 ok");
        assert_eq!(c3.hop_depth, 3);

        // Hop 4 exceeds max_hops=3.
        let cap_err = c3.advance("nodeE:fin").expect_err("must reject hop cap");
        assert!(cap_err.contains("跳数上限"));
    }

    #[test]
    fn same_account_guard_rejects_cross_account_mesh_group_and_grants() {
        let mut ext = Extensions::new();
        assert!(is_same_account_mesh_peer(&ext).is_none());

        // Cross-account MeshGroup member MUST be rejected.
        ext.insert(MeshPeerContext {
            remote_node_id: "peer-1".into(),
            account_id: "acc-other".into(),
            is_same_account: false,
            is_same_mesh_group: true,
            scopes: vec!["workbench".into()],
        });
        assert!(is_same_account_mesh_peer(&ext).is_none());

        // Same-account Mesh peer MUST pass.
        ext.insert(MeshPeerContext {
            remote_node_id: "peer-2".into(),
            account_id: "acc-self".into(),
            is_same_account: true,
            is_same_mesh_group: true,
            scopes: vec![],
        });
        assert!(is_same_account_mesh_peer(&ext).is_some());
        assert!(is_local_or_same_account_mesh_or_trusted_web(&ext));
    }

    #[test]
    fn share_prefs_default_true_and_filter_governance_agents() {
        let store = ConfigStore::in_memory().unwrap();
        assert!(is_agent_mesh_shared(&store, "intelligence-hub"));
        assert!(is_agent_mesh_shared(&store, "proj-erp"));
        assert!(!is_agent_mesh_shared(&store, "audit-officer"));
        assert!(!is_agent_mesh_shared(&store, "triad:guardian"));

        let mut prefs = load_share_prefs(&store);
        prefs.shared_overrides.insert("proj-erp".into(), false);
        save_share_prefs(&store, &prefs).unwrap();
        assert!(!is_agent_mesh_shared(&store, "proj-erp"));
        assert!(is_agent_mesh_shared(&store, "intelligence-hub"));
    }
}
