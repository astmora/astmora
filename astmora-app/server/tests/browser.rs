use std::{path::PathBuf, sync::Arc};

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::mpsc;
use tower::util::ServiceExt;

use astmora_server::{
    browser::{BrowserManager, ControlMode, PolicyMode},
    bus::AttentionBus,
    capability::CapabilityRegistry,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionKind,
        SessionStore, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    http::{router_with_browser, AppState},
    issues::WorkIssueStore,
    llm::{AcpRuntime, ApiLlmClient, LlmHub, LlmStore},
    memory::MemoryStore,
    runtime::{CompactPolicy, Runtime, ToolContext},
};

#[tokio::test]
async fn browser_native_bridge_policy_takeover_and_security_matrix() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("index.html"), "<!doctype html><title>Hi</title>").unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    let hub = agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let issues = WorkIssueStore::from_shared(shared).unwrap();

    let core_caps =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../astmora-core/capabilities");
    let caps = CapabilityRegistry::new(&core_caps);
    let llm_store = LlmStore::open_in_memory().ok();
    let api_client = Arc::new(ApiLlmClient::from_env(llm_store).unwrap());

    let runtime = Runtime::with_custom_client(
        api_client.clone(),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &ws,
    );

    let browser = BrowserManager::new(paths.data_dir().to_path_buf());
    let provider = browser.tool_provider();
    let llm = LlmHub::new(api_client, AcpRuntime::default());
    let app = router_with_browser(
        AppState {
            llm,
            runtime,
            workspace_root: ws.clone(),
            bus,
            devices,
            issues,
            config: astmora_server::config::ConfigStore::in_memory().unwrap(),
        },
        browser.clone(),
    );

    // 1. Security HTTP checks: javascript:, file:///etc/passwd, /etc/passwd fs, privileged proxy port (both with & without trailing slash).
    for (uri, method, body_opt, expected) in [
        (
            "/api/browser/open",
            "POST",
            Some(json!({ "url": "javascript:alert(1)" })),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/browser/open",
            "POST",
            Some(json!({ "url": "data:text/html,<h1>x</h1>" })),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/browser/open",
            "POST",
            Some(json!({ "url": "file:///etc/passwd" })),
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/preview/fs/etc/passwd",
            "GET",
            None,
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/preview/proxy/22",
            "GET",
            None,
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/preview/proxy/22/",
            "GET",
            None,
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let mut req_b = Request::builder().method(method).uri(uri);
        let body = if let Some(v) = body_opt {
            req_b = req_b.header("content-type", "application/json");
            Body::from(v.to_string())
        } else {
            Body::empty()
        };
        let resp = app.clone().oneshot(req_b.body(body).unwrap()).await.unwrap();
        assert_eq!(resp.status(), expected, "security check failed for {method} {uri}");
    }

    // Allowed workspace HTML file serves cleanly with 200.
    let ok_fs_uri = format!(
        "/api/preview/fs/{}",
        ws.join("index.html").to_string_lossy().trim_start_matches('/')
    );
    let ok_fs = app
        .clone()
        .oneshot(Request::builder().uri(&ok_fs_uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(ok_fs.status(), StatusCode::OK);

    // 2. Attach simulated Desktop Native Bridge and verify Agent `browser_control` routes through it + enforces Control & Policy!
    let (bridge_tx, mut bridge_rx) = mpsc::unbounded_channel::<String>();
    let bridge_id = browser.register_native_bridge(bridge_tx);
    browser.update_native_bridge_state(
        bridge_id,
        json!({
            "tabs": [{ "id": "t1", "url": "https://www.baidu.com/", "title": "百度一下", "active": true }],
            "active": { "id": "t1", "url": "https://www.baidu.com/", "title": "百度一下", "active": true },
            "console": [{ "ts_ms": 1, "level": "error", "text": "boom", "source": "console", "url": "https://www.baidu.com/", "line": 1 }],
            "network": [],
            "summary": { "consoleErrors": 1, "consoleWarnings": 0, "consoleTotal": 1, "networkFailed": 0, "networkTotal": 0 },
        }),
    );

    let browser_responder = browser.clone();
    let responder = tokio::spawn(async move {
        while let Some(raw) = bridge_rx.recv().await {
            let Ok(v) = serde_json::from_str::<Value>(&raw) else { continue };
            if v.get("type").and_then(Value::as_str) == Some("exec") {
                let req_id = v["req_id"].as_str().unwrap_or("").to_owned();
                let action = v["action"].as_str().unwrap_or("");
                let result = match action {
                    "snapshot" => json!({ "url": "https://www.baidu.com/", "title": "百度一下", "interactive": [{ "tag": "button", "selector": "#ok" }] }),
                    "screenshot" => json!({
                        "dataUrl": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
                        "width": 1280,
                        "height": 800
                    }),
                    "wait_for" => json!({ "ok": true, "matched": "selector", "elapsed_ms": 42 }),
                    "switch_tab" => json!({ "ok": true, "tab_id": v["params"]["tab_id"] }),
                    "click" => json!({ "ok": true, "via": "native_bridge", "selector": v["params"]["selector"] }),
                    _ => json!({ "ok": true, "action": action }),
                };
                browser_responder.resolve_native_bridge_result(bridge_id, &req_id, true, result, None);
            }
        }
    });

    let ctx = ToolContext {
        agent: hub,
        session_id: MAIN_SESSION_ID.to_owned(),
        session_kind: SessionKind::Main,
        workspace_root: ws.clone(),
        base_cwd: ws,
    };

    // 2a. `state` returns native bridge tabs and `backend.mode == "native"`.
    let st_out = provider
        .execute(&ctx, "browser_control", &json!({ "action": "state" }))
        .await
        .unwrap();
    assert!(st_out.ok);
    let st_json: Value = serde_json::from_str(&st_out.content).unwrap();
    assert_eq!(st_json["backend"]["mode"], "native");
    assert_eq!(st_json["active"]["url"], "https://www.baidu.com/");

    // 2b. `logs` returns native bridge console errors.
    let logs_out = provider
        .execute(&ctx, "browser_control", &json!({ "action": "logs" }))
        .await
        .unwrap();
    assert!(logs_out.ok);
    let logs_json: Value = serde_json::from_str(&logs_out.content).unwrap();
    assert_eq!(logs_json["summary"]["consoleErrors"], 1);

    // 2c. `click` in `auto` + `agent` mode succeeds through native bridge.
    let click_ok = provider
        .execute(&ctx, "browser_control", &json!({ "action": "click", "selector": "#ok" }))
        .await
        .unwrap();
    assert!(click_ok.ok, "expected click ok, got: {}", click_ok.content);
    let click_json: Value = serde_json::from_str(&click_ok.content).unwrap();
    assert_eq!(click_json["via"], "native_bridge");

    // 2c-ii. `screenshot` returns real multimodal PNG `ImageAttachment` straight to Vision LLMs!
    let shot_out = provider
        .execute(&ctx, "browser_control", &json!({ "action": "screenshot" }))
        .await
        .unwrap();
    assert!(shot_out.ok, "expected screenshot ok, got: {}", shot_out.content);
    assert_eq!(shot_out.images.len(), 1);
    assert_eq!(shot_out.images[0].mime_type, "image/png");
    assert!(!shot_out.images[0].data_base64.is_empty());

    // 2c-iii. `wait_for` and `switch_tab` route cleanly through native bridge.
    let wait_out = provider
        .execute(&ctx, "browser_control", &json!({ "action": "wait_for", "selector": "#ok", "timeout_ms": 2000 }))
        .await
        .unwrap();
    assert!(wait_out.ok, "expected wait_for ok: {}", wait_out.content);
    let switch_out = provider
        .execute(&ctx, "browser_control", &json!({ "action": "switch_tab", "tab_id": "t1" }))
        .await
        .unwrap();
    assert!(switch_out.ok, "expected switch_tab ok: {}", switch_out.content);

    // 2d. `human` takeover blocks writes (`click`) while still allowing read-only (`snapshot`).
    browser.set_control_mode(ControlMode::Human, "user", "manual login");
    let click_blocked = provider
        .execute(&ctx, "browser_control", &json!({ "action": "click", "selector": "#ok" }))
        .await
        .unwrap();
    assert!(!click_blocked.ok);
    assert!(click_blocked.content.contains("接管"));
    let snap_still_ok = provider
        .execute(&ctx, "browser_control", &json!({ "action": "snapshot" }))
        .await
        .unwrap();
    assert!(snap_still_ok.ok);

    // Hand back to Agent -> unblocked!
    browser.set_control_mode(ControlMode::Agent, "", "");

    // 2e. `read_only` policy blocks writes (`click`), allows `snapshot`.
    browser.set_policy_mode(PolicyMode::ReadOnly);
    let ro_blocked = provider
        .execute(&ctx, "browser_control", &json!({ "action": "click", "selector": "#ok" }))
        .await
        .unwrap();
    assert!(!ro_blocked.ok);
    assert!(ro_blocked.content.contains("只读"));

    // 2f. `local_only` policy blocks writes on public `https://www.baidu.com/`, allows `http://127.0.0.1:5173/`.
    browser.set_policy_mode(PolicyMode::LocalOnly);
    let public_blocked = provider
        .execute(&ctx, "browser_control", &json!({ "action": "click", "selector": "#ok" }))
        .await
        .unwrap();
    assert!(!public_blocked.ok);
    assert!(public_blocked.content.contains("公网"));

    let local_open = provider
        .execute(&ctx, "browser_control", &json!({ "action": "open", "url": "http://127.0.0.1:5173/" }))
        .await
        .unwrap();
    assert!(local_open.ok, "local_only should allow 127.0.0.1 open: {}", local_open.content);

    browser.unregister_native_bridge(bridge_id);
    responder.abort();
}
