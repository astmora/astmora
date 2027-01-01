#![allow(unused_imports)]
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, RwLock,
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::body::Bytes;
use base64::Engine as _;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex as AsyncMutex};

use crate::{
    domain::{host_matches_allowlist, AgentConfig, CredentialStore, SessionKind, HUB_AGENT_ID},
    llm::{ImageAttachment, ToolDefinition},
    runtime::{
        BroadcastEvent, Runtime, RuntimeEvent, ToolContext, ToolExecutionOutput, ToolProvider,
        ToolSafetyClass,
    },
};

use super::cdp::{
    inspect_element_js, map_key_combo, page_snapshot_js, resolve_cdp_ws_url,
    split_text_pseudo_selector_js, CdpClient, CdpEvent, ManagedChrome,
};

use super::*;

pub(super) struct AgentActionGuard {
    pub(super) mgr: BrowserManager,
}

impl Drop for AgentActionGuard {
    fn drop(&mut self) {
        let next = {
            let mut st = self
                .mgr
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.control.active_action = None;
            st.control.updated_at_ms = Utc::now().timestamp_millis();
            st.control.clone()
        };
        let _ = self
            .mgr
            .inner
            .stream_tx
            .send(StreamEvent::Control(next.clone()));
        self.mgr
            .push_native_bridge_msg(json!({ "type": "control", "control": next }));
    }
}

pub(super) fn active_tab_ref(st: &MutableState) -> Option<&TabState> {
    st.active_target_id
        .as_deref()
        .and_then(|id| st.tabs.iter().find(|t| t.target_id == id))
        .or_else(|| {
            st.tabs
                .iter()
                .rev()
                .find(|t| !t.url.is_empty() && t.url != "about:blank")
        })
}

pub(super) fn is_user_page_target(info: &Value) -> bool {
    let kind = info.get("type").and_then(Value::as_str).unwrap_or("");
    if kind != "page" {
        return false;
    }
    let url = info.get("url").and_then(Value::as_str).unwrap_or("");
    !url.starts_with("devtools://") && !url.starts_with("chrome-extension://")
}

pub(super) fn format_remote_object(obj: &Value) -> String {
    if let Some(val) = obj.get("value") {
        if let Some(s) = val.as_str() {
            return s.to_owned();
        }
        return val.to_string();
    }
    if let Some(desc) = obj.get("description").and_then(Value::as_str) {
        return desc.to_owned();
    }
    obj.get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

pub(super) fn is_local_or_lan_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.starts_with("/api/preview/") || trimmed == "about:blank" {
        return true;
    }
    let without_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);
    let host_port = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = if host_port.starts_with('[') {
        host_port
            .find(']')
            .map(|i| &host_port[..=i])
            .unwrap_or(host_port)
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    }
    .to_ascii_lowercase();
    host == "localhost"
        || host == "127.0.0.1"
        || host == "0.0.0.0"
        || host == "[::1]"
        || host.ends_with(".local")
        || host.starts_with("10.")
        || host.starts_with("192.168.")
        || is_rfc1918_172(&host)
}

pub(super) fn is_rfc1918_172(host: &str) -> bool {
    let Some(rest) = host.strip_prefix("172.") else {
        return false;
    };
    let Some(second) = rest.split('.').next().and_then(|s| s.parse::<u8>().ok()) else {
        return false;
    };
    (16..=31).contains(&second)
}

pub(super) fn truncate_utf8_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 || s.is_empty() {
        return String::new();
    }
    let mut count = 0usize;
    for (idx, _) in s.char_indices() {
        if count == max_chars {
            let mut out = s[..idx].to_owned();
            out.push_str("\n…[truncated]");
            return out;
        }
        count += 1;
    }
    s.to_owned()
}

pub(super) fn is_sensitive_param_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    [
        "token",
        "key",
        "secret",
        "password",
        "passwd",
        "pwd",
        "auth",
        "sig",
        "signature",
        "cookie",
        "session",
        "jwt",
        "code",
        "ticket",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub(super) fn redact_url_query_secrets(raw: &str) -> String {
    let Ok(mut parsed) = reqwest::Url::parse(raw) else {
        return raw.to_owned();
    };
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if pairs.is_empty() {
        return raw.to_owned();
    }
    if !pairs.iter().any(|(k, _)| is_sensitive_param_key(k)) {
        return raw.to_owned();
    }
    {
        let mut qp = parsed.query_pairs_mut();
        qp.clear();
        for (k, v) in pairs {
            if is_sensitive_param_key(&k) {
                qp.append_pair(&k, "[REDACTED]");
            } else {
                qp.append_pair(&k, &v);
            }
        }
    }
    parsed.to_string()
}

pub(super) fn contains_ascii_phrase_boundary(haystack_lower: &str, phrase_lower: &str) -> bool {
    if phrase_lower.is_empty() {
        return false;
    }
    let bytes = haystack_lower.as_bytes();
    let plen = phrase_lower.len();
    let mut start = 0usize;
    while let Some(offset) = haystack_lower[start..].find(phrase_lower) {
        let idx = start + offset;
        let end = idx + plen;
        let left_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let right_ok = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
        if start >= haystack_lower.len() {
            break;
        }
    }
    false
}

pub fn detect_high_risk_action(probe_text: &str, selector: Option<&str>) -> Option<String> {
    let combined = match selector {
        Some(sel) if !sel.trim().is_empty() => format!("{} {}", probe_text, sel),
        _ => probe_text.to_owned(),
    };
    let trimmed = combined.trim();
    if trimmed.is_empty() {
        return None;
    }

    const ZH_KEYWORDS: &[&str] = &[
        "删除",
        "移除",
        "销毁",
        "清空",
        "注销",
        "退订",
        "解散",
        "发布",
        "上线",
        "部署",
        "提交审批",
        "确认支付",
        "立即支付",
        "付款",
        "转账",
        "确认下单",
        "扣款",
        "重置密码",
        "撤销授权",
        "回收权限",
        "停用",
        "封禁",
    ];
    for kw in ZH_KEYWORDS {
        if trimmed.contains(kw) {
            return Some((*kw).to_owned());
        }
    }

    const EN_KEYWORDS: &[&str] = &[
        "confirm payment",
        "pay now",
        "delete",
        "destroy",
        "remove",
        "drop",
        "truncate",
        "purge",
        "uninstall",
        "revoke",
        "terminate",
        "publish",
        "deploy",
        "release",
        "checkout",
        "purchase",
        "transfer",
        "deactivate",
        "ban",
    ];
    let lower = trimmed.to_ascii_lowercase();
    for kw in EN_KEYWORDS {
        if contains_ascii_phrase_boundary(&lower, kw) {
            return Some((*kw).to_owned());
        }
    }
    None
}

/// fb_996e7028b25c: initiator-safety guard for the `browser_control` hand-back action.
///
/// Mirrors `DeviceTakeoverArbiter::resume_agent_by` (fb_cc7f35537a33): a Human takeover
/// whose `owner` was set by the USER channel (`owner == "user"` from
/// `/api/browser/control` mode=human) can only be lifted by the user. An AI tool call
/// (`hand_back_ai` / `resume_agent` action) is denied with actionable guidance; other
/// modes (HumanRequested raised by the agent itself) may be reverted by the agent so the
/// original request_human flow keeps working.
pub(super) fn hand_back_ai_guarded(mgr: &BrowserManager, agent_id: &str) -> ToolExecutionOutput {
    let cur = mgr.current_control();
    if cur.mode == ControlMode::Human && cur.owner == "user" {
        return ToolExecutionOutput::err(
            "用户已主动接管浏览器（用户发起），AI 不能自行交还控制权；请让用户在协作面板或浏览器工具栏点击「交还控制权给 Agent」。",
        );
    }
    let ctrl = mgr.set_control_mode(ControlMode::Agent, "", "agent handed control back");
    ToolExecutionOutput::ok_json(json!({
        "ok": true,
        "control": ctrl,
        "handed_back_by": agent_id,
    }))
}

