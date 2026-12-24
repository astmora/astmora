use std::net::SocketAddr;

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{
    proto::{
        EmailCodeLoginRequest, OAuthPollRequest, OAuthStartRequest, RegisterAccountRequest,
        SendEmailCodeRequest,
    },
    HubClient, SecretKey,
};
use axum::{
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use tokio::net::TcpListener;

async fn start_mock_oauth_provider() -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route(
            "/google/token",
            post(|| async {
                Json(json!({
                    "access_token": "mock_google_access_token",
                    "token_type": "Bearer"
                }))
            }),
        )
        .route(
            "/google/userinfo",
            get(|| async {
                Json(json!({
                    "sub": "google-uid-1001",
                    "email": "alice@example.com",
                    "email_verified": true,
                    "name": "Alice Google",
                    "picture": "https://example.com/alice.png"
                }))
            }),
        )
        .route(
            "/github/token",
            post(|| async {
                Json(json!({
                    "access_token": "mock_github_access_token",
                    "token_type": "bearer"
                }))
            }),
        )
        .route(
            "/github/user",
            get(|| async {
                Json(json!({
                    "id": 998877,
                    "login": "octo-bob",
                    "name": "Bob Octocat",
                    "email": null,
                    "avatar_url": "https://example.com/bob.png"
                }))
            }),
        )
        .route(
            "/github/emails",
            get(|| async {
                Json(json!([
                    { "email": "unverified@example.com", "primary": false, "verified": false },
                    { "email": "bob@example.com", "primary": true, "verified": true }
                ]))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock oauth");
    let addr: SocketAddr = listener.local_addr().expect("mock addr");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), task)
}

#[tokio::test]
async fn email_code_register_login_and_google_github_oauth_e2e() {
    let (mock_base, mock_task) = start_mock_oauth_provider().await;

    // Configure dev email echo + mock Google & GitHub OAuth endpoints for this test process.
    std::env::set_var("ASTMORA_HUB_DEV_ECHO_EMAIL_CODE", "1");
    std::env::set_var("ASTMORA_HUB_GOOGLE_CLIENT_ID", "test-google-cid");
    std::env::set_var("ASTMORA_HUB_GOOGLE_CLIENT_SECRET", "test-google-csec");
    std::env::set_var(
        "ASTMORA_HUB_GOOGLE_AUTH_URL",
        format!("{mock_base}/google/authorize"),
    );
    std::env::set_var(
        "ASTMORA_HUB_GOOGLE_TOKEN_URL",
        format!("{mock_base}/google/token"),
    );
    std::env::set_var(
        "ASTMORA_HUB_GOOGLE_USERINFO_URL",
        format!("{mock_base}/google/userinfo"),
    );
    std::env::set_var("ASTMORA_HUB_GITHUB_CLIENT_ID", "test-github-cid");
    std::env::set_var("ASTMORA_HUB_GITHUB_CLIENT_SECRET", "test-github-csec");
    std::env::set_var(
        "ASTMORA_HUB_GITHUB_AUTH_URL",
        format!("{mock_base}/github/authorize"),
    );
    std::env::set_var(
        "ASTMORA_HUB_GITHUB_TOKEN_URL",
        format!("{mock_base}/github/token"),
    );
    std::env::set_var(
        "ASTMORA_HUB_GITHUB_USERINFO_URL",
        format!("{mock_base}/github/user"),
    );
    std::env::set_var(
        "ASTMORA_HUB_GITHUB_EMAILS_URL",
        format!("{mock_base}/github/emails"),
    );

    let hub = HubServer::start(HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        db_path: None,
        allow_register: true,
        allow_anonymous_enroll: false,
        ..HubConfig::default()
    })
    .await
    .expect("start hub");

    let client = HubClient::new(hub.http_url().clone(), SecretKey::generate()).expect("client");

    // 1. Hub info advertises all enabled providers
    let info = client.hub_info().await.expect("hub info");
    assert!(info.auth_providers.password);
    assert!(info.auth_providers.email_code);
    assert!(info.auth_providers.google);
    assert!(info.auth_providers.github);

    // 2. Register with verified email + code + password
    let send_reg = client
        .send_email_code(&SendEmailCodeRequest {
            email: "Alice@Example.com".into(),
            purpose: Some("register".into()),
        })
        .await
        .expect("send register code");
    assert!(send_reg.ok);
    let reg_code = send_reg.debug_code.expect("dev debug code");
    assert_eq!(reg_code.len(), 6);

    // Cooldown rejects immediate second send to the same email
    let cooldown_err = client
        .send_email_code(&SendEmailCodeRequest {
            email: "alice@example.com".into(),
            purpose: Some("login".into()),
        })
        .await;
    assert!(cooldown_err.is_err(), "expected cooldown rate limit");

    // Wrong code is rejected
    let bad_reg = client
        .register_account_ex(&RegisterAccountRequest {
            handle: Some("alice_mail".into()),
            email: Some("alice@example.com".into()),
            code: Some("000000".into()),
            password: "secret-password".into(),
            display_name: Some("Alice".into()),
        })
        .await;
    assert!(bad_reg.is_err());

    // Valid code registers account and creates session
    let reg_auth = client
        .register_account_ex(&RegisterAccountRequest {
            handle: Some("alice_mail".into()),
            email: Some("alice@example.com".into()),
            code: Some(reg_code.clone()),
            password: "secret-password".into(),
            display_name: Some("Alice".into()),
        })
        .await
        .expect("register with email code");
    assert_eq!(reg_auth.handle, "alice_mail");
    assert_eq!(reg_auth.email.as_deref(), Some("alice@example.com"));

    // Can login by email OR by handle with password
    let login_by_email = client
        .login("alice@example.com", "secret-password")
        .await
        .expect("login by email");
    assert_eq!(login_by_email.account_id, reg_auth.account_id);

    let login_by_handle = client
        .login("alice_mail", "secret-password")
        .await
        .expect("login by handle");
    assert_eq!(login_by_handle.account_id, reg_auth.account_id);

    // 3. Passwordless email OTP login for a brand-new email auto-creates account
    let send_otp = client
        .send_email_code(&SendEmailCodeRequest {
            email: "charlie@example.com".into(),
            purpose: Some("login".into()),
        })
        .await
        .expect("send otp");
    let otp_code = send_otp.debug_code.expect("otp code");
    let otp_auth = client
        .login_with_email_code(&EmailCodeLoginRequest {
            email: "charlie@example.com".into(),
            code: otp_code.clone(),
            handle: None,
            password: None,
        })
        .await
        .expect("otp login");
    assert_eq!(otp_auth.email.as_deref(), Some("charlie@example.com"));
    assert_eq!(otp_auth.handle, "charlie");

    // Reusing the same OTP code fails (one-time consumption)
    let replay = client
        .login_with_email_code(&EmailCodeLoginRequest {
            email: "charlie@example.com".into(),
            code: otp_code,
            handle: None,
            password: None,
        })
        .await;
    assert!(replay.is_err(), "replayed email code must fail");

    // 4. Google OAuth links cleanly into Alice's existing verified-email account!
    let google_start = client
        .start_oauth("google", &OAuthStartRequest::default())
        .await
        .expect("start google oauth");
    let parsed_auth = reqwest::Url::parse(&google_start.auth_url).expect("parse auth url");
    let state_param = parsed_auth
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .expect("state query param");

    // Pending before callback
    let pending = client
        .poll_oauth(&OAuthPollRequest {
            poll_id: google_start.poll_id.clone(),
            poll_secret: google_start.poll_secret.clone(),
        })
        .await
        .expect("poll pending");
    assert_eq!(pending.status, "pending");

    // Simulate browser hitting Hub's Google callback endpoint
    let http = reqwest::Client::new();
    let cb_resp = http
        .get(format!(
            "{}/api/v1/auth/oauth/google/callback?state={state_param}&code=mock-g-code",
            hub.http_url().as_str().trim_end_matches('/')
        ))
        .send()
        .await
        .expect("google callback");
    assert!(cb_resp.status().is_success());

    let done = client
        .poll_oauth(&OAuthPollRequest {
            poll_id: google_start.poll_id.clone(),
            poll_secret: google_start.poll_secret.clone(),
        })
        .await
        .expect("poll completed");
    assert_eq!(done.status, "completed");
    let google_auth = done.auth.expect("google auth payload");
    assert_eq!(
        google_auth.account_id, reg_auth.account_id,
        "verified Google email should auto-link to existing account"
    );

    // Second poll with same poll_id is consumed/expired
    let second_poll = client
        .poll_oauth(&OAuthPollRequest {
            poll_id: google_start.poll_id,
            poll_secret: google_start.poll_secret,
        })
        .await
        .expect("second poll");
    assert_eq!(second_poll.status, "expired");

    // 5. GitHub OAuth creates new account for bob@example.com via verified /user/emails
    let gh_start = client
        .start_oauth("github", &OAuthStartRequest::default())
        .await
        .expect("start github oauth");
    let gh_url = reqwest::Url::parse(&gh_start.auth_url).expect("parse gh auth url");
    let gh_state = gh_url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .expect("gh state");
    let gh_cb = http
        .get(format!(
            "{}/api/v1/auth/oauth/github/callback?state={gh_state}&code=mock-gh-code",
            hub.http_url().as_str().trim_end_matches('/')
        ))
        .send()
        .await
        .expect("github callback");
    assert!(gh_cb.status().is_success());

    let gh_done = client
        .poll_oauth(&OAuthPollRequest {
            poll_id: gh_start.poll_id,
            poll_secret: gh_start.poll_secret,
        })
        .await
        .expect("poll github");
    assert_eq!(gh_done.status, "completed");
    let gh_auth = gh_done.auth.expect("github auth payload");
    assert_eq!(gh_auth.handle, "octo-bob");
    assert_eq!(gh_auth.email.as_deref(), Some("bob@example.com"));

    mock_task.abort();
    hub.shutdown().await;
}
