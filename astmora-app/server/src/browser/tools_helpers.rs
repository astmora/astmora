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
use super::tools::BrowserToolProvider;

impl BrowserToolProvider {
    pub(super) async fn click_clear_and_type(
        &self,
        mgr: &BrowserManager,
        selector: &str,
        text: &str,
        tab_id: Option<&str>,
    ) -> Result<(), String> {
        let target = self.resolve_selector_target(mgr, selector, tab_id).await?;
        let (x, y) = (target.x, target.y);
        let _ = mgr
            .dispatch_input(&json!({
                "type": "pointerdown", "x": x, "y": y,
                "button": "left", "buttons": 1, "click_count": 1,
            }))
            .await;
        let _ = mgr
            .dispatch_input(&json!({
                "type": "pointerup", "x": x, "y": y,
                "button": "left", "buttons": 0, "click_count": 1,
            }))
            .await;
        let _ = mgr
            .dispatch_input(&json!({ "type": "key", "key": "Control+a" }))
            .await;
        let _ = mgr
            .dispatch_input(&json!({ "type": "key", "key": "backspace" }))
            .await;
        mgr.dispatch_input(&json!({ "type": "type", "text": text }))
            .await
    }

    pub(super) async fn resolve_browser_credential_field(
        &self,
        mgr: &BrowserManager,
        ctx: &ToolContext,
        cred_id: &str,
        field: Option<&str>,
        tab_id: Option<&str>,
    ) -> Result<String, String> {
        let Some(store) = mgr.credentials() else {
            return Err("credential vault is not attached to browser manager".to_owned());
        };
        let actor = format!("agent:{}", ctx.agent.id);
        let resolved = store
            .resolve_for_agent(cred_id, &ctx.agent, true)
            .map_err(|e| e.to_string())?;

        // Verify current active page host against the credential's host allowlist to block phishing exfiltration!
        let current_url = mgr
            .evaluate_js("location.href", tab_id)
            .await
            .ok()
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_default();
        let page_host = reqwest::Url::parse(&current_url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
            .unwrap_or_default();

        let allowed_hosts = resolved.effective_allowed_hosts();
        if !allowed_hosts.is_empty()
            && (page_host.is_empty() || !host_matches_allowlist(&page_host, &allowed_hosts))
        {
            let msg =
                format!(
                "blocked filling credential '{}' into page host '{}' outside allowed_hosts {:?}",
                resolved.view.id,
                if page_host.is_empty() { "(unknown)" } else { &page_host },
                allowed_hosts
            );
            let _ = store.record_usage(
                &resolved.view.id,
                &actor,
                &ctx.session_id,
                "browser_fill",
                &page_host,
                false,
                &msg,
                false,
            );
            return Err(msg);
        }

        let value = match field {
            Some("username") => resolved
                .field("username")
                .or_else(|| resolved.field("user"))
                .or_else(|| resolved.field("email"))
                .or_else(|| resolved.field("account")),
            Some("password") => resolved
                .field("password")
                .or_else(|| resolved.field("pass"))
                .or_else(|| resolved.primary_secret()),
            Some(name) => resolved.field(name),
            None => resolved.primary_secret(),
        }
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            format!(
                "credential '{}' does not contain requested field '{}'",
                resolved.view.id,
                field.unwrap_or("(primary)")
            )
        })?;

        let _ = store.record_usage(
            &resolved.view.id,
            &actor,
            &ctx.session_id,
            "browser_fill",
            &page_host,
            true,
            &format!("filled field '{}'", field.unwrap_or("primary")),
            true,
        );
        Ok(value)
    }

    pub(super) async fn resolve_selector_target(
        &self,
        mgr: &BrowserManager,
        selector: &str,
        tab_id: Option<&str>,
    ) -> Result<ResolvedTarget, String> {
        let sel_json = serde_json::to_string(selector).map_err(|e| e.to_string())?;
        let splitter = split_text_pseudo_selector_js();
        let expr = format!(
            r#"(() => {{
  {splitter}
  const [base_sel, has_text] = __splitTextPseudo({sel_json});
  let all = Array.from(document.querySelectorAll(base_sel));
  if (has_text !== null) {{
    // Innermost-visible selection: drop outer wrappers (html/body/div#root) that merely
    // CONTAIN the real target, so clicks land on the target element itself, never on a
    // full-screen container center. Prefer the innermost VISIBLE match; if all matches are
    // invisible, fall back to the innermost match (hidden) rather than an outer container.
    const matched = all.filter(n => n.textContent && n.textContent.includes(has_text));
    const visible = matched.filter(n => {{ const r = n.getBoundingClientRect(); return r.width > 0 && r.height > 0; }});
    const innermostVisible = visible.filter(n => !visible.some(other => other !== n && n.contains(other)));
    const innermostAny = matched.filter(n => !matched.some(other => other !== n && n.contains(other)));
    all = innermostVisible.length ? innermostVisible : (innermostAny.length ? innermostAny : matched);
  }}
  if (!all.length) return {{ status: 'missing' }};
  const visible = all.find(n => {{
    const b = n.getBoundingClientRect();
    return b.width > 0 && b.height > 0;
  }});
  if (!visible) return {{ status: 'hidden' }};
  if (typeof visible.scrollIntoView === 'function') visible.scrollIntoView({{ block: 'center', inline: 'center' }});
  const r = visible.getBoundingClientRect();
  const isPass = visible.tagName === 'INPUT' && String(visible.type || '').toLowerCase() === 'password';
  const aria = visible.getAttribute('aria-label') || '';
  const titleAttr = visible.getAttribute('title') || '';
  const ph = visible.getAttribute('placeholder') || '';
  const nameAttr = visible.getAttribute('name') || '';
  const roleAttr = visible.getAttribute('role') || '';
  const rawTxt = isPass ? '密码输入框' : ((visible.innerText || visible.textContent || aria || titleAttr || ph || nameAttr || visible.tagName || '').replace(/\s+/g, ' ').trim());
  const label = (rawTxt || visible.tagName || '元素').slice(0, 60);
  const riskProbe = isPass
    ? ''
    : [visible.tagName, visible.getAttribute('type') || '', roleAttr, aria, titleAttr, nameAttr, visible.innerText || visible.textContent || '']
        .join(' ')
        .replace(/\s+/g, ' ')
        .trim()
        .slice(0, 240);
  return {{
    status: 'ok',
    x: r.left + r.width / 2,
    y: r.top + r.height / 2,
    rect: {{ x: r.left, y: r.top, width: r.width, height: r.height }},
    label,
    risk_probe: riskProbe,
  }};
}})()"#
        );
        let val = mgr.evaluate_js(&expr, tab_id).await?;
        match val.get("status").and_then(Value::as_str) {
            Some("hidden") => {
                return Err(format!(
                    "匹配选择器 `{selector}` 的元素当前不可见（0×0），请先调用 snapshot 获取可见交互元素的选择器"
                ));
            }
            Some("ok") => {}
            _ => return Err(format!("未找到匹配选择器 `{selector}` 的可见元素")),
        }
        let x = val
            .get("x")
            .and_then(Value::as_f64)
            .ok_or_else(|| format!("未找到匹配选择器 `{selector}` 的可见元素"))?;
        let y = val
            .get("y")
            .and_then(Value::as_f64)
            .ok_or_else(|| format!("未找到匹配选择器 `{selector}` 的可见元素"))?;
        let rect = val.get("rect").and_then(|r| {
            Some(ActionRect {
                x: r.get("x")?.as_f64()?,
                y: r.get("y")?.as_f64()?,
                width: r.get("width")?.as_f64()?,
                height: r.get("height")?.as_f64()?,
            })
        });
        let label = val
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| truncate_utf8_chars(selector, 48));
        let risk_probe = val
            .get("risk_probe")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        Ok(ResolvedTarget {
            x,
            y,
            rect,
            label,
            risk_probe,
        })
    }

    pub(super) async fn probe_point_target(
        &self,
        mgr: &BrowserManager,
        x: f64,
        y: f64,
        tab_id: Option<&str>,
    ) -> ResolvedTarget {
        let expr = format!(
            r#"(() => {{
  const hit = document.elementFromPoint({x}, {y});
  if (!hit) return null;
  const el = (hit.closest && hit.closest('button,a,[role="button"],input[type="submit"],input[type="button"],[role="menuitem"]')) || hit;
  const r = el.getBoundingClientRect();
  const isPass = el.tagName === 'INPUT' && String(el.type || '').toLowerCase() === 'password';
  const aria = el.getAttribute ? (el.getAttribute('aria-label') || '') : '';
  const titleAttr = el.getAttribute ? (el.getAttribute('title') || '') : '';
  const ph = el.getAttribute ? (el.getAttribute('placeholder') || '') : '';
  const nameAttr = el.getAttribute ? (el.getAttribute('name') || '') : '';
  const roleAttr = el.getAttribute ? (el.getAttribute('role') || '') : '';
  const typeAttr = el.getAttribute ? (el.getAttribute('type') || '') : '';
  const rawTxt = isPass ? '密码输入框' : ((el.innerText || el.textContent || aria || titleAttr || ph || nameAttr || el.tagName || '').replace(/\s+/g, ' ').trim());
  const riskProbe = isPass
    ? ''
    : [el.tagName, typeAttr, roleAttr, aria, titleAttr, nameAttr, el.innerText || el.textContent || '']
        .join(' ')
        .replace(/\s+/g, ' ')
        .trim()
        .slice(0, 240);
  return {{
    rect: r && r.width > 0 && r.height > 0 ? {{ x: r.left, y: r.top, width: r.width, height: r.height }} : null,
    label: (rawTxt || el.tagName || '位置').slice(0, 60),
    risk_probe: riskProbe,
  }};
}})()"#
        );
        if let Ok(val) = mgr.evaluate_js(&expr, tab_id).await {
            if val.is_object() {
                let rect = val.get("rect").and_then(|r| {
                    Some(ActionRect {
                        x: r.get("x")?.as_f64()?,
                        y: r.get("y")?.as_f64()?,
                        width: r.get("width")?.as_f64()?,
                        height: r.get("height")?.as_f64()?,
                    })
                });
                let label = val
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("({:.0}, {:.0})", x, y));
                let risk_probe = val
                    .get("risk_probe")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                return ResolvedTarget {
                    x,
                    y,
                    rect,
                    label,
                    risk_probe,
                };
            }
        }
        ResolvedTarget {
            x,
            y,
            rect: None,
            label: format!("({:.0}, {:.0})", x, y),
            risk_probe: String::new(),
        }
    }
}


pub(super) fn browser_control_tool_def() -> ToolDefinition {
    ToolDefinition {
        name: "browser_control".to_owned(),
        description: "Control and visually inspect this agent's isolated Workbench browser (or an App Tab temporarily leased to this agent by the user). Use `snapshot` for structured DOM/interactive elements, `screenshot` to visually inspect the rendered page with vision, `wait_for` to wait for async UI/AJAX elements, `inspect` to pick an element, `logs` for Console/Network errors, `open`/`click`/`type`/`fill_credential`/`key`/`scroll`/`navigate`/`switch_tab`/`close_tab`/`eval` to interact (supports zero-leak Credential Vault autofill via `credential_id`), or `request_human` for login/CAPTCHA.".to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["state", "snapshot", "screenshot", "wait_for", "inspect", "logs", "open", "click", "type", "fill_credential", "key", "scroll", "navigate", "switch_tab", "close_tab", "eval", "request_human", "hand_back_ai"],
                    "description": "Browser operation to perform."
                },
                "url": { "type": "string", "description": "URL for `open`." },
                "new_tab": { "type": "boolean", "description": "Open in a new tab for `open`." },
                "selector": { "type": "string", "description": "CSS selector for `click`, `type`, `inspect`, or `wait_for`." },
                "x": { "type": "number", "description": "Viewport X coordinate for `click` or `inspect`." },
                "y": { "type": "number", "description": "Viewport Y coordinate for `click` or `inspect`." },
                "text": { "type": "string", "description": "Text to insert (`type`) or wait for (`wait_for`)." },
                "credential_id": { "type": "string", "description": "Saved Credential Vault ID for zero-leak secret typing (`type` or `fill_credential`)." },
                "credential_field": { "type": "string", "description": "Credential field name to type when using `type` with `credential_id` (e.g. 'username', 'password', 'token')." },
                "username_selector": { "type": "string", "description": "CSS selector for username/email input in `fill_credential`." },
                "password_selector": { "type": "string", "description": "CSS selector for password input in `fill_credential`." },
                "submit_selector": { "type": "string", "description": "Optional CSS selector for login submit button in `fill_credential`." },
                "url_contains": { "type": "string", "description": "Substring to wait for in `location.href` (`wait_for`)." },
                "timeout_ms": { "type": "integer", "description": "Timeout in ms for `wait_for` (200-15000, default 5000)." },
                "clear": { "type": "boolean", "description": "Clear input before typing (`type`) or clear log buffers (`logs`)." },
                "submit": { "type": "boolean", "description": "Press Enter after typing (`type` or `fill_credential`)." },
                "key": { "type": "string", "description": "Key or combo for `key` (e.g. `enter`, `escape`, `Control+a`, `up`)." },
                "delta_x": { "type": "number", "description": "Horizontal scroll delta for `scroll`." },
                "delta_y": { "type": "number", "description": "Vertical scroll delta for `scroll`." },
                "nav_action": { "type": "string", "enum": ["back", "forward", "reload"], "description": "History action for `navigate`." },
                "expression": { "type": "string", "description": "JavaScript expression for `eval`." },
                "reason": { "type": "string", "description": "Reason shown to the user for `request_human`." },
                "tab_id": { "type": "string", "description": "Optional target tab ID (required for `switch_tab`/`close_tab`)." }
            },
            "required": ["action"]
        }),
    }
}

