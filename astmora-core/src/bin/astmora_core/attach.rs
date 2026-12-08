use std::{
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
};

use futures::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use astmora_core::domain::{HUB_AGENT_ID, MAIN_SESSION_ID};

#[derive(Clone, Debug)]
pub struct AttachOptions {
    pub url: Option<String>,
    pub agent_id: String,
    pub session_id: String,
    pub token: Option<String>,
    pub once: Option<String>,
    pub resume_history: bool,
}

impl Default for AttachOptions {
    fn default() -> Self {
        Self {
            url: None,
            agent_id: HUB_AGENT_ID.to_owned(),
            session_id: MAIN_SESSION_ID.to_owned(),
            token: std::env::var("ASTMORA_DAEMON_TOKEN")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            once: None,
            resume_history: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct DiscoveryFile {
    origin: String,
    #[serde(default)]
    pid: u32,
}

pub fn parse_attach_args(args: &[String], resume_history: bool) -> AttachOptions {
    let mut opts = AttachOptions {
        resume_history,
        ..AttachOptions::default()
    };
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--url" | "-u" if i + 1 < args.len() => {
                opts.url = Some(args[i + 1].trim().to_owned());
                i += 2;
                continue;
            }
            "--agent" | "-a" if i + 1 < args.len() => {
                opts.agent_id = args[i + 1].trim().to_owned();
                i += 2;
                continue;
            }
            "--session" | "-s" if i + 1 < args.len() => {
                opts.session_id = args[i + 1].trim().to_owned();
                i += 2;
                continue;
            }
            "--token" | "-t" if i + 1 < args.len() => {
                let t = args[i + 1].trim().to_owned();
                if !t.is_empty() {
                    opts.token = Some(t);
                }
                i += 2;
                continue;
            }
            "--once" if i + 1 < args.len() => {
                opts.once = Some(args[i + 1].clone());
                i += 2;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    opts
}

pub fn resolve_daemon_origin(
    explicit_url: Option<&str>,
    home_override: Option<&Path>,
) -> Result<String, String> {
    if let Some(u) = explicit_url.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(u.trim_end_matches('/').to_owned());
    }
    if let Ok(env_u) = std::env::var("ASTMORA_DAEMON_URL") {
        let clean = env_u.trim();
        if !clean.is_empty() {
            return Ok(clean.trim_end_matches('/').to_owned());
        }
    }

    let mut homes: Vec<PathBuf> = Vec::new();
    if let Some(h) = home_override {
        homes.push(h.to_path_buf());
    }
    if let Ok(env_h) = std::env::var("ASTMORA_HOME") {
        let clean = env_h.trim();
        if !clean.is_empty() {
            homes.push(PathBuf::from(clean));
        }
    }
    if let Some(h) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        homes.push(PathBuf::from(h).join(".astmora"));
    }

    for home in homes {
        let runtime_file = home.join("daemon.runtime.json");
        if let Ok(raw) = std::fs::read_to_string(&runtime_file) {
            if let Ok(info) = serde_json::from_str::<DiscoveryFile>(&raw) {
                let origin = info.origin.trim().trim_end_matches('/').to_owned();
                if !origin.is_empty() {
                    return Ok(origin);
                }
            }
        }
    }

    Err(
        "could not locate running astmora daemon (checked --url, ASTMORA_DAEMON_URL, $ASTMORA_HOME/daemon.runtime.json, ~/.astmora/daemon.runtime.json)"
            .to_owned(),
    )
}

fn with_auth(req: reqwest::RequestBuilder, token: Option<&str>) -> reqwest::RequestBuilder {
    match token.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => req.bearer_auth(t),
        None => req,
    }
}

async fn check_daemon_health(
    client: &Client,
    origin: &str,
    token: Option<&str>,
) -> Result<(), String> {
    let url = format!("{origin}/health");
    let resp = with_auth(client.get(&url), token)
        .send()
        .await
        .map_err(|e| format!("connect {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("daemon health returned status {}", resp.status()));
    }
    Ok(())
}

async fn print_session_resume(
    client: &Client,
    origin: &str,
    agent_id: &str,
    session_id: &str,
    token: Option<&str>,
) -> Result<(), String> {
    let url = format!("{origin}/api/agent/{agent_id}/sessions/{session_id}");
    let resp = with_auth(client.get(&url), token)
        .send()
        .await
        .map_err(|e| format!("fetch session {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GET {url} failed: {}", resp.status()));
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("parse session JSON: {e}"))?;
    let entries = val.get("entries").and_then(Value::as_array).or_else(|| {
        val.get("session")
            .and_then(|s| s.get("entries"))
            .and_then(Value::as_array)
    });
    if let Some(items) = entries {
        let start = items.len().saturating_sub(12);
        println!(
            "[resume] {agent_id}/{session_id} ({} entries, showing last {})",
            items.len(),
            items.len() - start
        );
        for item in &items[start..] {
            let role = item
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let content = item
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !content.is_empty() {
                let preview: String = content.chars().take(160).collect();
                println!("  [{role}] {preview}");
            }
        }
    } else {
        println!("[resume] attached to {agent_id}/{session_id}");
    }
    Ok(())
}

async fn stream_chat_turn(
    client: &Client,
    origin: &str,
    agent_id: &str,
    session_id: &str,
    token: Option<&str>,
    message: &str,
) -> Result<(), String> {
    let url = format!("{origin}/api/agent/{agent_id}/chat");
    let resp = with_auth(client.post(&url), token)
        .json(&json!({
            "message": message,
            "session_id": session_id,
        }))
        .send()
        .await
        .map_err(|e| format!("POST {url}: {e}"))?;
    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("chat request failed ({code}): {body}"));
    }

    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut printed_delta = false;
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("read SSE stream: {e}"))?;
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(pos) = buf.find('\n') {
            let line = buf[..pos].trim_end_matches('\r').to_owned();
            buf.drain(..=pos);
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let trimmed = data.trim();
            if trimmed.is_empty() || trimmed == "[DONE]" {
                continue;
            }
            if let Ok(ev) = serde_json::from_str::<Value>(trimmed) {
                match ev.get("type").and_then(Value::as_str).unwrap_or("") {
                    "content_delta" | "delta" => {
                        if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                            print!("{d}");
                            let _ = io::stdout().flush();
                            printed_delta = true;
                        }
                    }
                    "tool_start" => {
                        let name = ev.get("name").and_then(Value::as_str).unwrap_or("tool");
                        eprintln!("[tool:start] {name}");
                    }
                    "tool_result" | "tool_end" => {
                        let name = ev.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let ok = ev.get("ok").and_then(Value::as_bool).unwrap_or(true);
                        eprintln!("[tool:{}] {name}", if ok { "ok" } else { "err" });
                    }
                    "approval_required" => {
                        let aid = ev
                            .get("approval_id")
                            .or_else(|| ev.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("?");
                        let summary = ev.get("summary").and_then(Value::as_str).unwrap_or("");
                        eprintln!("[approval_needed id={aid}] {summary} (use /approve {aid} or /deny {aid})");
                    }
                    "done" => {
                        if !printed_delta {
                            if let Some(c) = ev.get("content").and_then(Value::as_str) {
                                print!("{c}");
                            }
                        }
                        println!();
                    }
                    "error" => {
                        let msg = ev
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        eprintln!("\n[error] {msg}");
                    }
                    _ => {}
                }
            }
        }
    }
    if printed_delta {
        let _ = io::stdout().flush();
    }
    Ok(())
}

async fn execute_slash_or_prompt(
    client: &Client,
    origin: &str,
    opts: &AttachOptions,
    input: &str,
) -> Result<bool, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(true);
    }
    if matches!(trimmed, "/quit" | "/exit") {
        return Ok(false);
    }
    if trimmed == "/trace" {
        let url = format!(
            "{origin}/api/agent/{}/sessions/{}/trace?limit=40",
            opts.agent_id, opts.session_id
        );
        let resp = with_auth(client.get(&url), opts.token.as_deref())
            .send()
            .await
            .map_err(|e| format!("GET {url}: {e}"))?;
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        println!("{}", serde_json::to_string_pretty(&val).unwrap());
        return Ok(true);
    }
    if trimmed == "/stop" {
        let url = format!("{origin}/api/agent/{}/stop", opts.agent_id);
        let resp = with_auth(client.post(&url), opts.token.as_deref())
            .json(&json!({ "session_id": opts.session_id }))
            .send()
            .await
            .map_err(|e| format!("POST {url}: {e}"))?;
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        println!("{}", serde_json::to_string_pretty(&val).unwrap());
        return Ok(true);
    }
    if let Some(msg) = trimmed.strip_prefix("/steer ") {
        let url = format!("{origin}/api/agent/{}/steer", opts.agent_id);
        let resp = with_auth(client.post(&url), opts.token.as_deref())
            .json(&json!({
                "session_id": opts.session_id,
                "message": msg.trim(),
            }))
            .send()
            .await
            .map_err(|e| format!("POST {url}: {e}"))?;
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        println!("{}", serde_json::to_string_pretty(&val).unwrap());
        return Ok(true);
    }
    if let Some(aid) = trimmed.strip_prefix("/approve ") {
        let url = format!("{origin}/api/security/approvals/{}/resolve", aid.trim());
        let resp = with_auth(client.post(&url), opts.token.as_deref())
            .json(&json!({ "decision": "allow_once" }))
            .send()
            .await
            .map_err(|e| format!("POST {url}: {e}"))?;
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        println!("{}", serde_json::to_string_pretty(&val).unwrap());
        return Ok(true);
    }
    if let Some(aid) = trimmed.strip_prefix("/deny ") {
        let url = format!("{origin}/api/security/approvals/{}/resolve", aid.trim());
        let resp = with_auth(client.post(&url), opts.token.as_deref())
            .json(&json!({ "decision": "deny", "reason": "denied from attach cli" }))
            .send()
            .await
            .map_err(|e| format!("POST {url}: {e}"))?;
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        println!("{}", serde_json::to_string_pretty(&val).unwrap());
        return Ok(true);
    }

    stream_chat_turn(
        client,
        origin,
        &opts.agent_id,
        &opts.session_id,
        opts.token.as_deref(),
        trimmed,
    )
    .await?;
    Ok(true)
}

pub async fn run_attach_command(opts: AttachOptions) -> i32 {
    let origin = match resolve_daemon_origin(opts.url.as_deref(), None) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let client = Client::new();
    if let Err(e) = check_daemon_health(&client, &origin, opts.token.as_deref()).await {
        eprintln!("error: {e}");
        return 1;
    }

    if opts.resume_history {
        if let Err(e) = print_session_resume(
            &client,
            &origin,
            &opts.agent_id,
            &opts.session_id,
            opts.token.as_deref(),
        )
        .await
        {
            eprintln!("error: {e}");
            return 1;
        }
    }

    if let Some(ref single) = opts.once {
        return match execute_slash_or_prompt(&client, &origin, &opts, single).await {
            Ok(_) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        };
    }

    println!(
        "[attached] origin={origin} agent={} session={}",
        opts.agent_id, opts.session_id
    );
    println!("Commands: /trace | /steer <msg> | /approve <id> | /deny <id> | /stop | /quit");

    // Background SSE event listener for approval notifications and async trace spans.
    let ev_url = format!(
        "{origin}/api/events?agent_id={}&session_id={}",
        opts.agent_id, opts.session_id
    );
    let ev_client = client.clone();
    let ev_token = opts.token.clone();
    let ev_task = tokio::spawn(async move {
        if let Ok(resp) = with_auth(ev_client.get(&ev_url), ev_token.as_deref())
            .send()
            .await
        {
            let mut stream = resp.bytes_stream();
            let mut buf = String::new();
            while let Some(Ok(chunk)) = stream.next().await {
                buf.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(pos) = buf.find('\n') {
                    let line = buf[..pos].trim().to_owned();
                    buf.drain(..=pos);
                    if let Some(data) = line.strip_prefix("data:") {
                        if let Ok(v) = serde_json::from_str::<Value>(data.trim()) {
                            let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
                            if kind == "approval_required" {
                                let aid = v
                                    .get("approval_id")
                                    .or_else(|| v.get("id"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("?");
                                eprintln!("\n[event:approval_required id={aid}] use /approve {aid} or /deny {aid}");
                            }
                        }
                    }
                }
            }
        }
    });

    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        print!("astmora[{}:{}]> ", opts.agent_id, opts.session_id);
        let _ = io::stdout().flush();
        let Some(Ok(line)) = lines.next() else {
            break;
        };
        match execute_slash_or_prompt(&client, &origin, &opts, &line).await {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => eprintln!("error: {e}"),
        }
    }

    ev_task.abort();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_daemon_origin_from_explicit_or_runtime_json() {
        let tmp = tempfile::tempdir().unwrap();
        let discovery_path = tmp.path().join("daemon.runtime.json");
        std::fs::write(
            &discovery_path,
            r#"{"pid":1234,"origin":"http://127.0.0.1:19455/"}"#,
        )
        .unwrap();

        let explicit =
            resolve_daemon_origin(Some("http://127.0.0.1:9999/"), Some(tmp.path())).unwrap();
        assert_eq!(explicit, "http://127.0.0.1:9999");

        if std::env::var_os("ASTMORA_DAEMON_URL").is_none() {
            let from_file = resolve_daemon_origin(None, Some(tmp.path())).unwrap();
            assert_eq!(from_file, "http://127.0.0.1:19455");
        }
    }
}
