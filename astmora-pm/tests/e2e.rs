use std::sync::{Arc, Mutex};

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tower::util::ServiceExt;

use astmora_pm::{hmac_sha256_hex, http::build_router, store::PmStore, AppState, PmConfig};

async fn send_req(
    app: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(tok) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let req_body = if let Some(v) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(builder.body(req_body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn json_req(
    app: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (status, txt) = send_req(app, method, path, token, body).await;
    let val = serde_json::from_str(&txt).unwrap_or_else(|_| json!({ "raw": txt }));
    (status, val)
}

#[tokio::test]
async fn manifest_ui_rest_and_mcp_full_lifecycle() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("pm.db");
    let store = PmStore::open(&db_path).unwrap();
    let state = AppState::new(
        store,
        PmConfig {
            bind: "127.0.0.1:9100".into(),
            db_path,
            public_url: Some("http://pm.local:9100".into()),
            token: Some("pm-secret-token".into()),
            astmora_url: None,
            event_secret: None,
            sso_secret: None,
            default_agent_id: "agent-lead".into(),
        },
    );
    let app = build_router(state);

    // 1. Manifest & UI & Health work and report bearer auth
    let (m_code, manifest) =
        json_req(&app, "GET", "/.well-known/astmora-plugin.json", None, None).await;
    assert_eq!(m_code, StatusCode::OK);
    assert_eq!(manifest["id"], json!("astmora-pm"));
    assert_eq!(manifest["schema_version"], json!(1));
    assert_eq!(manifest["auth_type"], json!("bearer"));
    assert_eq!(manifest["health_url"], json!("/health"));
    assert_eq!(manifest["mcp_url"], json!("/mcp"));
    assert_eq!(manifest["rpc_url"], json!("/rpc"));
    assert_eq!(manifest["ui_url"], json!("http://pm.local:9100/ui"));
    assert_eq!(
        manifest["nav_entry"]["open_mode"],
        json!("embed")
    );
    assert_eq!(
        manifest["contributes"]["slash_commands"][0]["name"],
        json!("pm")
    );
    assert_eq!(
        manifest["contributes"]["workbench_panels"][0]["id"],
        json!("pm")
    );

    let (ui_code, ui_html) = send_req(&app, "GET", "/ui", None, None).await;
    assert_eq!(ui_code, StatusCode::OK);
    assert!(ui_html.contains("Astmora 项目管理"));

    // 2. Bearer auth blocks unauthenticated REST & MCP calls
    let (unauth_code, _) = json_req(&app, "GET", "/api/projects", None, None).await;
    assert_eq!(unauth_code, StatusCode::UNAUTHORIZED);

    let (unauth_mcp, _) = json_req(
        &app,
        "POST",
        "/mcp",
        None,
        Some(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
    )
    .await;
    assert_eq!(unauth_mcp, StatusCode::UNAUTHORIZED);

    let tok = Some("pm-secret-token");

    // 3. Create project, milestone, item, comment, and test case via REST
    let (p_code, p_resp) = json_req(
        &app,
        "POST",
        "/api/projects",
        tok,
        Some(json!({
            "key": "core",
            "name": "Core Platform",
            "lead": "alice"
        })),
    )
    .await;
    assert_eq!(p_code, StatusCode::CREATED);
    assert_eq!(p_resp["project"]["key"], json!("CORE"));
    let pid = p_resp["project"]["id"].as_str().unwrap().to_string();

    // 3b. Unified Plugin RPC endpoint works for both `list_projects` and `pm_project_summary`
    let (rpc_code, rpc_resp) = json_req(
        &app,
        "POST",
        "/rpc",
        tok,
        Some(json!({ "method": "list_projects", "params": {} })),
    )
    .await;
    assert_eq!(rpc_code, StatusCode::OK, "rpc failed: {rpc_resp}");
    assert_eq!(rpc_resp["ok"], json!(true));
    assert_eq!(rpc_resp["result"]["projects"][0]["key"], json!("CORE"));

    let (ms_code, ms_resp) = json_req(
        &app,
        "POST",
        "/api/milestones",
        tok,
        Some(json!({
            "project_id": pid,
            "title": "Sprint 1",
            "due_date": "2026-12-30"
        })),
    )
    .await;
    assert_eq!(ms_code, StatusCode::CREATED);
    let mid = ms_resp["milestone"]["id"].as_str().unwrap().to_string();

    let (i_code, i_resp) = json_req(
        &app,
        "POST",
        "/api/items",
        tok,
        Some(json!({
            "project_id": pid,
            "milestone_id": mid,
            "kind": "story",
            "title": "Implement plugin bridge",
            "priority": "p0",
            "assignee": "bob",
            "start_date": "2026-12-01",
            "due_date": "2026-12-18"
        })),
    )
    .await;
    assert_eq!(i_code, StatusCode::CREATED);
    assert_eq!(i_resp["item"]["seq_key"], json!("CORE-1"));

    // 4. Exercise MCP handshake, notifications/initialized (202), tools/list (12 tools), tools/call
    let (init_code, init_resp) = json_req(
        &app,
        "POST",
        "/mcp",
        tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26" }
        })),
    )
    .await;
    assert_eq!(init_code, StatusCode::OK);
    assert_eq!(
        init_resp["result"]["serverInfo"]["name"],
        json!("astmora-pm")
    );

    let (notif_code, _) = send_req(
        &app,
        "POST",
        "/mcp",
        tok,
        Some(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })),
    )
    .await;
    assert_eq!(notif_code, StatusCode::ACCEPTED);

    let (tl_code, tl_resp) = json_req(
        &app,
        "POST",
        "/mcp",
        tok,
        Some(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })),
    )
    .await;
    assert_eq!(tl_code, StatusCode::OK);
    let tools = tl_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 12);

    // Call MCP pm_create_item -> should assign CORE-2
    let (mc_code, mc_resp) = json_req(
        &app,
        "POST",
        "/mcp",
        tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "pm_create_item",
                "arguments": {
                    "project_id": "CORE",
                    "title": "Add QA regression tests",
                    "kind": "task",
                    "priority": "p1",
                    "status": "done",
                    "milestone_id": mid
                }
            }
        })),
    )
    .await;
    assert_eq!(mc_code, StatusCode::OK);
    let mc_text = mc_resp["result"]["content"][0]["text"].as_str().unwrap();
    let mc_parsed: Value = serde_json::from_str(mc_text).unwrap();
    assert_eq!(mc_parsed["item"]["seq_key"], json!("CORE-2"));

    // Call MCP pm_upsert_testcase and pm_project_summary
    let (tc_code, _) = json_req(
        &app,
        "POST",
        "/mcp",
        tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "pm_upsert_testcase",
                "arguments": {
                    "project_id": pid,
                    "item_id": "CORE-1",
                    "title": "Verify bridge origin check",
                    "status": "passed",
                    "last_run_by": "qa-mcp"
                }
            }
        })),
    )
    .await;
    assert_eq!(tc_code, StatusCode::OK);

    let (sum_code, sum_resp) = json_req(
        &app,
        "POST",
        "/mcp",
        tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "pm_project_summary",
                "arguments": { "project_id": "CORE" }
            }
        })),
    )
    .await;
    assert_eq!(sum_code, StatusCode::OK);
    let sum_text = sum_resp["result"]["content"][0]["text"].as_str().unwrap();
    let summary: Value = serde_json::from_str(sum_text).unwrap();
    assert_eq!(summary["total_items"], json!(2));
    assert_eq!(summary["by_status"]["done"], json!(1));
    assert_eq!(summary["test_cases_by_status"]["passed"], json!(1));
    assert_eq!(summary["milestones"][0]["progress_pct"], json!(50));
}

#[tokio::test]
async fn dispatch_signs_hmac_and_callback_moves_item_to_in_review() {
    let captured: Arc<Mutex<Option<(String, Value)>>> = Arc::new(Mutex::new(None));
    let cap_clone = captured.clone();

    let mock_astmora = Router::new().route(
        "/api/plugins/external/astmora-pm/events",
        post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
            let cap = cap_clone.clone();
            async move {
                let sig = headers
                    .get("x-astmora-signature-256")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let payload: Value = serde_json::from_slice(&body).unwrap();
                *cap.lock().unwrap() = Some((sig, payload));
                (
                    StatusCode::CREATED,
                    Json(json!({
                        "accepted": true,
                        "job": { "id": "job-e2e-77", "status": "queued" }
                    })),
                )
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let mock_handle = tokio::spawn(async move {
        axum::serve(listener, mock_astmora).await.unwrap();
    });

    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("pm_dispatch.db");
    let store = PmStore::open(&db_path).unwrap();
    let secret = "hmac-shared-secret-99";
    let state = AppState::new(
        store,
        PmConfig {
            bind: "127.0.0.1:9100".into(),
            db_path,
            public_url: Some("http://pm.local:9100".into()),
            token: None,
            astmora_url: Some(format!("http://{mock_addr}")),
            event_secret: Some(secret.into()),
            sso_secret: None,
            default_agent_id: "agent-dev".into(),
        },
    );
    let app = build_router(state);

    let (_, p_resp) = json_req(
        &app,
        "POST",
        "/api/projects",
        None,
        Some(json!({ "key": "OPS", "name": "Ops Automation" })),
    )
    .await;
    let pid = p_resp["project"]["id"].as_str().unwrap().to_string();

    let (_, i_resp) = json_req(
        &app,
        "POST",
        "/api/items",
        None,
        Some(json!({
            "project_id": pid,
            "title": "Auto-remediate alerts",
            "status": "todo",
            "priority": "p0"
        })),
    )
    .await;
    let item_id = i_resp["item"]["id"].as_str().unwrap().to_string();
    let seq_key = i_resp["item"]["seq_key"].as_str().unwrap().to_string();
    assert_eq!(seq_key, "OPS-1");

    // 1. Dispatch outbound event to mock Astmora server
    let (d_code, d_resp) = json_req(
        &app,
        "POST",
        &format!("/api/items/{seq_key}/dispatch"),
        None,
        Some(json!({ "agent_id": "agent-sre", "instructions": "Run diagnostics first." })),
    )
    .await;
    assert_eq!(d_code, StatusCode::ACCEPTED);
    assert_eq!(d_resp["job_id"], json!("job-e2e-77"));
    assert_eq!(d_resp["item"]["status"], json!("in_progress"));
    assert_eq!(d_resp["item"]["linked_job_id"], json!("job-e2e-77"));

    let (sig_hdr, sent_payload) = captured.lock().unwrap().clone().unwrap();
    assert!(sig_hdr.starts_with("sha256="));
    assert_eq!(sent_payload["agent_id"], json!("agent-sre"));
    assert_eq!(
        sent_payload["callback_url"],
        json!("http://pm.local:9100/api/callbacks/job")
    );
    assert_eq!(
        sent_payload["external_ref"],
        json!(format!("astmora-pm:item:{item_id}"))
    );

    // 2. Callback without valid HMAC is rejected
    let cb_body = json!({
        "job_id": "job-e2e-77",
        "status": "done",
        "result_summary": "All alerts cleared."
    });
    let (bad_cb, _) = json_req(&app, "POST", "/api/callbacks/job", None, Some(cb_body.clone())).await;
    assert_eq!(bad_cb, StatusCode::UNAUTHORIZED);

    // 3. Callback with valid HMAC moves item to in_review and logs comment
    let raw_cb = cb_body.to_string();
    let cb_sig = format!("sha256={}", hmac_sha256_hex(secret, raw_cb.as_bytes()));
    let cb_req = Request::builder()
        .method("POST")
        .uri("/api/callbacks/job")
        .header(header::CONTENT_TYPE, "application/json")
        .header("X-Astmora-Signature-256", cb_sig)
        .body(Body::from(raw_cb))
        .unwrap();
    let cb_resp = app.clone().oneshot(cb_req).await.unwrap();
    assert_eq!(cb_resp.status(), StatusCode::OK);

    let (detail_code, detail) =
        json_req(&app, "GET", &format!("/api/items/{seq_key}"), None, None).await;
    assert_eq!(detail_code, StatusCode::OK);
    assert_eq!(detail["item"]["status"], json!("in_review"));
    assert!(detail["comments"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["body"].as_str().unwrap_or("").contains("All alerts cleared.")));

    mock_handle.abort();
}

#[tokio::test]
async fn astmora_sso_multiuser_collab_and_rbac() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("pm_sso.db");
    let store = PmStore::open(&db_path).unwrap();
    let sso_secret = "shared-astmora-sso-secret-xyz";
    let state = AppState::new(
        store,
        PmConfig {
            bind: "127.0.0.1:9102".into(),
            db_path,
            sso_secret: Some(sso_secret.into()),
            ..PmConfig::default()
        },
    );
    let app = build_router(state);

    let sso_req = |method: &str,
                   uri: &str,
                   user_id: &str,
                   handle: &str,
                   name_enc: &str,
                   role: &str,
                   relation: &str,
                   bad_sig: bool,
                   body: Option<Value>| {
        let app = app.clone();
        let method = method.to_owned();
        let uri = uri.to_owned();
        let user_id = user_id.to_owned();
        let handle = handle.to_owned();
        let name_enc = name_enc.to_owned();
        let role = role.to_owned();
        let relation = relation.to_owned();
        async move {
            let ts = chrono::Utc::now().timestamp().to_string();
            let payload = format!("{ts}\nastmora-pm\n{user_id}\n{handle}\n{role}\n{relation}");
            let sig = if bad_sig {
                "deadbeef".to_owned()
            } else {
                hmac_sha256_hex(sso_secret, payload.as_bytes())
            };
            let mut builder = Request::builder()
                .method(method.as_str())
                .uri(uri.as_str())
                .header("x-astmora-user-id", &user_id)
                .header("x-astmora-user-handle", &handle)
                .header("x-astmora-user-name", &name_enc)
                .header("x-astmora-device-name", "test-device")
                .header("x-astmora-user-role", &role)
                .header("x-astmora-user-relation", &relation)
                .header("x-astmora-auth-ts", &ts)
                .header("x-astmora-auth-sig", &sig);
            let req = if let Some(b) = body {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                builder.body(Body::from(b.to_string())).unwrap()
            } else {
                builder.body(Body::empty()).unwrap()
            };
            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
                .await
                .unwrap();
            let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            (status, val)
        }
    };

    // 1. Forged signature MUST be rejected with 401
    let (bad_code, _) = sso_req(
        "GET",
        "/api/me",
        "acct_evil",
        "evil",
        "Evil",
        "admin",
        "owner",
        true,
        None,
    )
    .await;
    assert_eq!(bad_code, StatusCode::UNAUTHORIZED);

    // 2. Host owner auto-provisions as admin & creates project
    let (me_code, me_owner) = sso_req(
        "GET",
        "/api/me",
        "acct_owner",
        "maxen",
        "Maxen",
        "admin",
        "owner",
        false,
        None,
    )
    .await;
    assert_eq!(me_code, StatusCode::OK);
    assert_eq!(me_owner["user"]["role"], json!("admin"));
    assert_eq!(me_owner["sso_authenticated"], json!(true));

    let (p_code, p_val) = sso_req(
        "POST",
        "/api/projects",
        "acct_owner",
        "maxen",
        "Maxen",
        "admin",
        "owner",
        false,
        Some(json!({ "key": "COLLAB", "name": "多人协作项目" })),
    )
    .await;
    assert_eq!(p_code, StatusCode::CREATED);
    let pid = p_val["project"]["id"].as_str().unwrap().to_owned();
    assert_eq!(p_val["project"]["lead"], json!("maxen"));

    // 3. HubNet viewer joins automatically (JIT) with UTF-8 Chinese name, can read, CANNOT write
    let (v_me_code, v_me) = sso_req(
        "GET",
        "/api/me",
        "acct_alice",
        "alice",
        "%E5%BC%A0%E4%B8%89",
        "viewer",
        "hubnet",
        false,
        None,
    )
    .await;
    assert_eq!(v_me_code, StatusCode::OK);
    assert_eq!(v_me["user"]["display_name"], json!("张三"));
    assert_eq!(v_me["user"]["role"], json!("viewer"));
    assert_eq!(v_me["can_write"], json!(false));

    let (v_write, _) = sso_req(
        "POST",
        "/api/items",
        "acct_alice",
        "alice",
        "%E5%BC%A0%E4%B8%89",
        "viewer",
        "hubnet",
        false,
        Some(json!({ "project_id": pid, "title": "不应被允许" })),
    )
    .await;
    assert_eq!(v_write, StatusCode::FORBIDDEN);

    // 4. Owner promotes Alice from viewer -> member; Alice can now create items & comment with verified identity
    let (role_code, role_val) = sso_req(
        "PATCH",
        "/api/members/acct_alice/role",
        "acct_owner",
        "maxen",
        "Maxen",
        "admin",
        "owner",
        false,
        Some(json!({ "role": "member" })),
    )
    .await;
    assert_eq!(role_code, StatusCode::OK);
    assert_eq!(role_val["member"]["role"], json!("member"));

    // Subsequent visit keeps promoted `member` role even if gateway header sends default `viewer`
    let (i_code, i_val) = sso_req(
        "POST",
        "/api/items",
        "acct_alice",
        "alice",
        "%E5%BC%A0%E4%B8%89",
        "viewer",
        "hubnet",
        false,
        Some(json!({ "project_id": pid, "title": "跨账号协作工单", "assignee": "maxen" })),
    )
    .await;
    assert_eq!(i_code, StatusCode::CREATED);
    let item_id = i_val["item"]["id"].as_str().unwrap().to_owned();
    assert_eq!(i_val["item"]["reporter"], json!("alice"));

    let (c_code, c_val) = sso_req(
        "POST",
        &format!("/api/items/{item_id}/comments"),
        "acct_alice",
        "alice",
        "%E5%BC%A0%E4%B8%89",
        "member",
        "hubnet",
        false,
        Some(json!({ "author": "spoofed-author", "body": "已通过 HubNet 免登评论！" })),
    )
    .await;
    assert_eq!(c_code, StatusCode::CREATED);
    assert_eq!(c_val["comment"]["author"], json!("张三 (@alice)"));

    // 5. Non-admin member cannot delete projects or dispatch host AI agents
    let (del_code, _) = sso_req(
        "DELETE",
        &format!("/api/projects/{pid}"),
        "acct_alice",
        "alice",
        "%E5%BC%A0%E4%B8%89",
        "member",
        "hubnet",
        false,
        None,
    )
    .await;
    assert_eq!(del_code, StatusCode::FORBIDDEN);

    let (disp_code, _) = sso_req(
        "POST",
        &format!("/api/items/{item_id}/dispatch"),
        "acct_alice",
        "alice",
        "%E5%BC%A0%E4%B8%89",
        "member",
        "hubnet",
        false,
        Some(json!({})),
    )
    .await;
    assert_eq!(disp_code, StatusCode::FORBIDDEN);

    // 6. Members list contains both owner and Alice
    let (m_code, m_val) = sso_req(
        "GET",
        "/api/members",
        "acct_owner",
        "maxen",
        "Maxen",
        "admin",
        "owner",
        false,
        None,
    )
    .await;
    assert_eq!(m_code, StatusCode::OK);
    assert_eq!(m_val["members"].as_array().unwrap().len(), 2);
}
