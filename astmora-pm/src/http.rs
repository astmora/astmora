use std::{
    convert::Infallible,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    body::Bytes,
    extract::{Extension, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse, Redirect, Response,
    },
    routing::{get, patch, post},
    Json, Router,
};
use chrono::Utc;
use futures_core::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::cors::{Any, CorsLayer};

use crate::{
    constant_time_eq, hmac_sha256_hex, percent_decode_utf8,
    mcp::{handle_mcp_request, JsonRpcRequest},
    store::{
        CreateItemInput, CreateMilestoneInput, CreateProjectInput, ListItemsFilter, PmError,
        PmMember, SsoMemberUpsert, UpdateItemInput, UpdateMilestoneInput, UpdateProjectInput,
        UpdateTestCaseInput, UpsertTestCaseInput,
    },
    AppState,
};

/// Verified caller identity attached by `astmora_sso_middleware`.
#[derive(Debug, Clone)]
pub struct CallerContext {
    pub member: PmMember,
    pub sso_authenticated: bool,
}

impl CallerContext {
    pub fn can_write(&self) -> bool {
        matches!(self.member.role.as_str(), "admin" | "member")
    }

    pub fn is_admin(&self) -> bool {
        self.member.role == "admin"
    }

    pub fn display_actor(&self) -> String {
        if !self.member.display_name.is_empty() && self.member.display_name != self.member.handle {
            format!("{} (@{})", self.member.display_name, self.member.handle)
        } else if !self.member.handle.is_empty() {
            format!("@{}", self.member.handle)
        } else {
            self.member.id.clone()
        }
    }

    pub fn handle_or_name(&self) -> String {
        if !self.member.handle.is_empty() {
            self.member.handle.clone()
        } else {
            self.member.display_name.clone()
        }
    }
}

fn hdr_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn default_local_caller() -> CallerContext {
    let now = Utc::now().to_rfc3339();
    CallerContext {
        member: PmMember {
            id: "local-owner".to_owned(),
            handle: "owner".to_owned(),
            display_name: "本机管理员".to_owned(),
            avatar_url: String::new(),
            role: "admin".to_owned(),
            relation: "owner".to_owned(),
            last_device: "local".to_owned(),
            first_seen_at: now.clone(),
            last_seen_at: now,
        },
        sso_authenticated: false,
    }
}

async fn astmora_sso_middleware(
    State(state): State<Arc<AppState>>,
    mut req: axum::extract::Request,
    next: Next,
) -> Response {
    let headers = req.headers();
    if let Some(user_id) = hdr_str(headers, "x-astmora-user-id") {
        let handle = hdr_str(headers, "x-astmora-user-handle").unwrap_or_else(|| user_id.clone());
        let display_name = hdr_str(headers, "x-astmora-user-name")
            .map(|s| percent_decode_utf8(&s))
            .unwrap_or_else(|| handle.clone());
        let avatar_url = hdr_str(headers, "x-astmora-user-avatar").unwrap_or_default();
        let device_name = hdr_str(headers, "x-astmora-device-name")
            .map(|s| percent_decode_utf8(&s))
            .unwrap_or_default();
        let relation = hdr_str(headers, "x-astmora-user-relation").unwrap_or_else(|| "hubnet".to_owned());
        let role = hdr_str(headers, "x-astmora-user-role").unwrap_or_else(|| "member".to_owned());

        if let Some(secret) = state.config.sso_secret.as_deref() {
            let ts_str = hdr_str(headers, "x-astmora-auth-ts").unwrap_or_default();
            let sig = hdr_str(headers, "x-astmora-auth-sig").unwrap_or_default();
            let ts_ok = ts_str
                .parse::<i64>()
                .ok()
                .is_some_and(|ts| (Utc::now().timestamp() - ts).abs() <= 300);
            let payload = format!("{ts_str}\nastmora-pm\n{user_id}\n{handle}\n{role}\n{relation}");
            let expected = hmac_sha256_hex(secret, payload.as_bytes());
            if !ts_ok || !constant_time_eq(sig.as_bytes(), expected.as_bytes()) {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": "Astmora SSO 身份签名校验失败" })),
                )
                    .into_response();
            }
        }

        let upsert = SsoMemberUpsert {
            id: user_id,
            handle,
            display_name,
            avatar_url,
            default_role: role,
            relation,
            device_name,
        };
        let member = match state.store.upsert_sso_member(&upsert) {
            Ok(m) => m,
            Err(e) => return ApiError(e).into_response(),
        };
        req.extensions_mut().insert(CallerContext {
            member,
            sso_authenticated: true,
        });
    } else {
        req.extensions_mut().insert(default_local_caller());
    }
    next.run(req).await
}

fn ensure_write(caller: &CallerContext) -> Result<(), Response> {
    if caller.can_write() {
        Ok(())
    } else {
        Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "当前为只读访客角色（viewer），无权修改数据，请联系管理员升级为协作成员" })),
        )
            .into_response())
    }
}

fn ensure_admin(caller: &CallerContext) -> Result<(), Response> {
    if caller.is_admin() {
        Ok(())
    } else {
        Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "仅管理员可执行此操作" })),
        )
            .into_response())
    }
}

struct ChannelSseStream {
    rx: tokio::sync::mpsc::Receiver<Result<Event, Infallible>>,
}

impl Stream for ChannelSseStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

const EMBEDDED_UI_HTML: &str = include_str!("../ui/index.html");

#[derive(Debug)]
struct ApiError(PmError);

impl From<PmError> for ApiError {
    fn from(value: PmError) -> Self {
        Self(value)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, msg) = match &self.0 {
            PmError::InvalidInput(m) => (StatusCode::BAD_REQUEST, m.clone()),
            PmError::NotFound(m) => (StatusCode::NOT_FOUND, m.clone()),
            PmError::Conflict(m) => (StatusCode::CONFLICT, m.clone()),
            PmError::Db(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            PmError::Io(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
        (status, Json(json!({ "error": msg }))).into_response()
    }
}

fn resolve_base_url(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(pub_url) = &state.config.public_url {
        let trimmed = pub_url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Some(host) = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("http://{host}");
    }
    format!("http://{}", state.config.bind)
}

async fn bearer_auth_middleware(
    State(state): State<Arc<AppState>>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    let Some(expected) = state.config.token.as_deref() else {
        return next.run(req).await;
    };
    let supplied = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")))
        .map(str::trim);

    match supplied {
        Some(tok) if constant_time_eq(tok.as_bytes(), expected.as_bytes()) => next.run(req).await,
        _ => (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid or missing bearer token" })),
        )
            .into_response(),
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let protected_routes = Router::new()
        .route("/mcp", post(mcp_endpoint))
        .route("/rpc", post(rpc_endpoint))
        .route("/api/me", get(get_me))
        .route("/api/members", get(list_members))
        .route("/api/members/{id}/role", patch(update_member_role))
        .route("/api/events", get(stream_events))
        .route("/api/projects", get(list_projects).post(create_project))
        .route(
            "/api/projects/{id}",
            get(get_project).patch(update_project).delete(delete_project),
        )
        .route("/api/projects/{id}/summary", get(project_summary))
        .route(
            "/api/milestones",
            get(list_milestones).post(create_milestone),
        )
        .route(
            "/api/milestones/{id}",
            patch(update_milestone).delete(delete_milestone),
        )
        .route("/api/items", get(list_items).post(create_item))
        .route(
            "/api/items/{id}",
            get(get_item).patch(update_item).delete(delete_item),
        )
        .route("/api/items/{id}/comments", post(add_comment))
        .route("/api/items/{id}/dispatch", post(dispatch_item))
        .route(
            "/api/testcases",
            get(list_test_cases).post(create_test_case),
        )
        .route(
            "/api/testcases/{id}",
            patch(update_test_case).delete(delete_test_case),
        )
        .route("/api/demo/seed", post(seed_demo))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            astmora_sso_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            bearer_auth_middleware,
        ));

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/", get(|| async { Redirect::temporary("/ui") }))
        .route("/ui", get(serve_ui))
        .route("/health", get(health))
        .route("/.well-known/astmora-plugin.json", get(manifest))
        .route("/api/callbacks/job", post(job_callback))
        .merge(protected_routes)
        .layer(cors)
        .with_state(state)
}

async fn serve_ui() -> Html<&'static str> {
    Html(EMBEDDED_UI_HTML)
}

async fn health(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let projects = state.store.list_projects()?;
    Ok(Json(json!({
        "status": "ok",
        "service": "astmora-pm",
        "version": env!("CARGO_PKG_VERSION"),
        "projects": projects.len()
    })))
}

async fn manifest(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Json<Value> {
    let base = resolve_base_url(&state, &headers);
    let ui_url = format!("{base}/ui");
    let auth_type = if state.config.token.is_some() {
        "bearer"
    } else {
        "none"
    };
    Json(json!({
        "schema_version": 1,
        "id": "astmora-pm",
        "name": "Astmora 项目管理系统",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "独立项目管理系统外部插件，提供多项目研发看板、列表、甘特时间线、里程碑、QA 测试用例、统计分析与 AI Agent 任务双向联动。",
        "category": "engineering",
        "icon": "folder-kanban",
        "health_url": "/health",
        "mcp_url": "/mcp",
        "rpc_url": "/rpc",
        "auth_type": auth_type,
        "capabilities": ["tools", "prompt", "ui"],
        "ui_url": ui_url,
        "nav_entry": {
            "url": ui_url,
            "title": "项目管理",
            "icon": "folder-kanban",
            "open_mode": "embed",
            "show_in_sidebar": true,
            "app_chrome": true,
            "accent_color": "#20744a"
        },
        "contributes": {
            "commands": [
                {
                    "id": "open-pm",
                    "title": "打开项目管理系统",
                    "category": "项目管理",
                    "description": "打开完整研发看板、甘特图与测试用例管理",
                    "icon": "folder-kanban",
                    "action": { "type": "open_ui" }
                },
                {
                    "id": "open-pm-panel",
                    "title": "在右侧工作台打开 PM",
                    "category": "项目管理",
                    "description": "边对话边查看和派发项目研发任务",
                    "icon": "folder-kanban",
                    "action": { "type": "open_panel", "target": "pm" }
                }
            ],
            "slash_commands": [
                {
                    "name": "pm",
                    "title": "项目管理 MCP 助手",
                    "description": "通过 Astmora PM MCP 工具查询或管理项目任务",
                    "arg_hint": "<查询或任务描述>",
                    "action": {
                        "type": "run_prompt",
                        "prompt": "请使用 Astmora PM MCP 工具处理以下项目管理请求：{{args}}"
                    }
                }
            ],
            "workbench_panels": [
                {
                    "id": "pm",
                    "title": "PM",
                    "icon": "folder-kanban",
                    "url": "/ui",
                    "default_width": 560
                }
            ],
            "status_bar": [
                {
                    "id": "pm-quick",
                    "side": "right",
                    "priority": 82,
                    "label": "PM",
                    "title": "在右侧工作台打开 Astmora PM",
                    "tone": "default",
                    "command": "open-pm-panel"
                }
            ],
            "composer_actions": [
                {
                    "id": "pm-panel",
                    "label": "项目管理",
                    "title": "在右侧工作台打开项目管理协作",
                    "icon": "folder-kanban",
                    "command": "open-pm-panel"
                }
            ]
        },
        "prompt_hint": "You are connected to Astmora PM via MCP tools (pm_list_projects, pm_create_project, pm_list_items, pm_get_item, pm_create_item, pm_update_item, pm_add_comment, pm_list_milestones, pm_create_milestone, pm_list_testcases, pm_upsert_testcase, pm_project_summary). Keep item statuses, test case results, and review comments updated as you complete work."
    }))
}

async fn mcp_endpoint(
    State(state): State<Arc<AppState>>,
    Json(req): Json<JsonRpcRequest>,
) -> Response {
    handle_mcp_request(state, req).await
}

#[derive(Debug, Deserialize)]
struct PluginRpcPayload {
    method: String,
    #[serde(default)]
    params: Value,
}

async fn rpc_endpoint(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PluginRpcPayload>,
) -> Result<Json<Value>, ApiError> {
    let raw_method = req.method.trim();
    if raw_method == "seed_demo" {
        let seeded = state.store.seed_demo_if_empty()?;
        return Ok(Json(json!({ "ok": true, "result": { "seeded": seeded } })));
    }
    let tool_name = if raw_method.starts_with("pm_") {
        raw_method.to_owned()
    } else {
        format!("pm_{raw_method}")
    };
    let result = crate::mcp::dispatch_tool(&state.store, &tool_name, req.params)?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

async fn get_me(Extension(caller): Extension<CallerContext>) -> Json<Value> {
    Json(json!({
        "user": caller.member,
        "sso_authenticated": caller.sso_authenticated,
        "can_write": caller.can_write(),
        "can_admin": caller.is_admin(),
    }))
}

async fn list_members(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let members = state.store.list_members()?;
    Ok(Json(json!({ "members": members })))
}

#[derive(Debug, Deserialize)]
struct UpdateMemberRolePayload {
    role: String,
}

async fn update_member_role(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Path(id): Path<String>,
    Json(input): Json<UpdateMemberRolePayload>,
) -> Response {
    if let Err(resp) = ensure_admin(&caller) {
        return resp;
    }
    match state.store.update_member_role(&id, &input.role) {
        Ok(member) => {
            state.broadcast_event("member_changed", None, &caller.handle_or_name());
            Json(json!({ "member": member })).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn stream_events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut bcast_rx = state.events_tx.subscribe();
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(32);
    tokio::spawn(async move {
        let _ = tx
            .send(Ok(Event::default().event("connected").data("{\"ok\":true}")))
            .await;
        loop {
            match bcast_rx.recv().await {
                Ok(val) => {
                    let payload = serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_owned());
                    if tx
                        .send(Ok(Event::default().event("change").data(payload)))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if tx
                        .send(Ok(Event::default()
                            .event("change")
                            .data("{\"type\":\"resync\"}")))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    Sse::new(ChannelSseStream { rx }).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(20))
            .text("ping"),
    )
}

async fn list_projects(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let projects = state.store.list_projects()?;
    Ok(Json(json!({ "projects": projects })))
}

async fn create_project(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Json(mut input): Json<CreateProjectInput>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    if input.lead.trim().is_empty() && caller.sso_authenticated {
        input.lead = caller.handle_or_name();
    }
    match state.store.create_project(input) {
        Ok(project) => {
            state.broadcast_event("project_changed", Some(&project.id), &caller.handle_or_name());
            (StatusCode::CREATED, Json(json!({ "project": project }))).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn get_project(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let project = state.store.get_project(&id)?;
    Ok(Json(json!({ "project": project })))
}

async fn update_project(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Path(id): Path<String>,
    Json(input): Json<UpdateProjectInput>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    match state.store.update_project(&id, input) {
        Ok(project) => {
            state.broadcast_event("project_changed", Some(&project.id), &caller.handle_or_name());
            Json(json!({ "project": project })).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn delete_project(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = ensure_admin(&caller) {
        return resp;
    }
    match state.store.delete_project(&id) {
        Ok(()) => {
            state.broadcast_event("project_changed", Some(&id), &caller.handle_or_name());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn project_summary(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let summary = state.store.project_summary(&id)?;
    Ok(Json(serde_json::to_value(summary).unwrap_or(Value::Null)))
}

#[derive(Debug, Default, Deserialize)]
struct ProjectFilterQuery {
    project_id: Option<String>,
}

async fn list_milestones(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ProjectFilterQuery>,
) -> Result<Json<Value>, ApiError> {
    let milestones = state.store.list_milestones(q.project_id.as_deref())?;
    Ok(Json(json!({ "milestones": milestones })))
}

async fn create_milestone(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Json(input): Json<CreateMilestoneInput>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    match state.store.create_milestone(input) {
        Ok(milestone) => {
            state.broadcast_event(
                "milestone_changed",
                Some(&milestone.project_id),
                &caller.handle_or_name(),
            );
            (StatusCode::CREATED, Json(json!({ "milestone": milestone }))).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn update_milestone(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Path(id): Path<String>,
    Json(input): Json<UpdateMilestoneInput>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    match state.store.update_milestone(&id, input) {
        Ok(milestone) => {
            state.broadcast_event(
                "milestone_changed",
                Some(&milestone.project_id),
                &caller.handle_or_name(),
            );
            Json(json!({ "milestone": milestone })).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn delete_milestone(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    match state.store.delete_milestone(&id) {
        Ok(()) => {
            state.broadcast_event("milestone_changed", None, &caller.handle_or_name());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn list_items(
    State(state): State<Arc<AppState>>,
    Query(filter): Query<ListItemsFilter>,
) -> Result<Json<Value>, ApiError> {
    let items = state.store.list_items(&filter)?;
    Ok(Json(json!({ "items": items })))
}

async fn create_item(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Json(mut input): Json<CreateItemInput>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    if input.reporter.trim().is_empty() && caller.sso_authenticated {
        input.reporter = caller.handle_or_name();
    }
    match state.store.create_item(input) {
        Ok(item) => {
            state.broadcast_event("item_changed", Some(&item.project_id), &caller.handle_or_name());
            (StatusCode::CREATED, Json(json!({ "item": item }))).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn get_item(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let detail = state.store.get_item_detail(&id)?;
    Ok(Json(serde_json::to_value(detail).unwrap_or(Value::Null)))
}

async fn update_item(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Path(id): Path<String>,
    Json(mut input): Json<UpdateItemInput>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    if caller.sso_authenticated {
        input.actor = Some(caller.display_actor());
    }
    match state.store.update_item(&id, input) {
        Ok(item) => {
            state.broadcast_event("item_changed", Some(&item.project_id), &caller.handle_or_name());
            Json(json!({ "item": item })).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn delete_item(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    match state.store.delete_item(&id) {
        Ok(()) => {
            state.broadcast_event("item_changed", None, &caller.handle_or_name());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct AddCommentPayload {
    #[serde(default = "default_author")]
    author: String,
    body: String,
}

fn default_author() -> String {
    "user".to_string()
}

async fn add_comment(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Path(id): Path<String>,
    Json(input): Json<AddCommentPayload>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    let author = if caller.sso_authenticated {
        caller.display_actor()
    } else {
        input.author
    };
    match state.store.add_comment(&id, &author, &input.body) {
        Ok(comment) => {
            state.broadcast_event("comment_added", None, &caller.handle_or_name());
            (StatusCode::CREATED, Json(json!({ "comment": comment }))).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

#[derive(Debug, Default, Deserialize)]
struct DispatchPayload {
    agent_id: Option<String>,
    lane: Option<String>,
    #[serde(default)]
    instructions: String,
}

async fn dispatch_item(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<DispatchPayload>,
) -> Response {
    if let Err(resp) = ensure_admin(&caller) {
        return resp;
    }
    let Some(astmora_base) = state
        .config
        .astmora_url
        .as_deref()
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| !s.is_empty())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "astmora_url (--astmora-url / ASTMORA_SERVER_URL) is not configured" })),
        )
            .into_response();
    };

    let item = match state.store.get_item(&id) {
        Ok(it) => it,
        Err(err) => return ApiError(err).into_response(),
    };

    let agent_id = input
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let a = item.assignee.trim();
            if a.is_empty() { None } else { Some(a) }
        })
        .unwrap_or(&state.config.default_agent_id)
        .to_string();

    let self_base = resolve_base_url(&state, &headers);
    let callback_url = format!("{self_base}/api/callbacks/job");
    let mut prompt = format!(
        "Work Item {} ({} / {}): {}\n\nDescription:\n{}\n",
        item.seq_key, item.kind, item.priority, item.title, item.description
    );
    if !input.instructions.trim().is_empty() {
        prompt.push_str("\nAdditional Instructions:\n");
        prompt.push_str(input.instructions.trim());
        prompt.push('\n');
    }
    prompt.push_str(&format!(
        "\nWhen finished, summarize your changes and update status via Astmora PM MCP item {}.",
        item.seq_key
    ));

    let external_ref = format!("astmora-pm:item:{}", item.id);
    let dedup_key = format!("astmora-pm:{}:{}", item.id, Utc::now().timestamp_millis());
    let mut event_body = json!({
        "event_type": "work_item.dispatched",
        "dispatch_mode": "queue",
        "agent_id": agent_id,
        "title": format!("[{}] {}", item.seq_key, item.title),
        "prompt": prompt,
        "external_ref": external_ref,
        "dedup_key": dedup_key,
        "callback_url": callback_url
    });
    if let Some(lane) = input.lane.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        event_body["lane"] = json!(lane);
    }
    if let Some(secret) = state.config.event_secret.as_deref() {
        event_body["callback_secret"] = json!(secret);
    }

    let raw_bytes = match serde_json::to_vec(&event_body) {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("failed to serialize event: {e}") })),
            )
                .into_response();
        }
    };

    let target_url = format!("{astmora_base}/api/plugins/external/astmora-pm/events");
    let mut req_builder = state
        .http_client
        .post(&target_url)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(secret) = state.config.event_secret.as_deref() {
        let sig = hmac_sha256_hex(secret, &raw_bytes);
        req_builder = req_builder.header("X-Astmora-Signature-256", format!("sha256={sig}"));
    }

    let upstream_resp = match req_builder.body(raw_bytes).send().await {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("failed to reach Astmora server: {e}") })),
            )
                .into_response();
        }
    };

    let upstream_status = upstream_resp.status();
    let upstream_text = upstream_resp.text().await.unwrap_or_default();
    let upstream_json: Value = serde_json::from_str(&upstream_text)
        .unwrap_or_else(|_| json!({ "raw": upstream_text }));

    if !upstream_status.is_success() {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": format!("Astmora server returned {}", upstream_status),
                "upstream": upstream_json
            })),
        )
            .into_response();
    }

    let job_id = upstream_json
        .pointer("/job/id")
        .or_else(|| upstream_json.get("job_id"))
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let updated = match state.store.update_item(
        &item.id,
        UpdateItemInput {
            status: Some("in_progress".to_string()),
            linked_job_id: Some(job_id.clone()),
            actor: Some(format!("dispatch:{agent_id}")),
            ..Default::default()
        },
    ) {
        Ok(u) => u,
        Err(err) => return ApiError(err).into_response(),
    };

    let _ = state.store.add_comment(
        &item.id,
        "astmora-dispatch",
        &format!(
            "Dispatched to Astmora agent `{agent_id}`{}",
            job_id
                .as_deref()
                .map(|j| format!(" (job_id: {j})"))
                .unwrap_or_default()
        ),
    );

    (
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": true,
            "job_id": job_id,
            "item": updated,
            "upstream": upstream_json
        })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct JobCallbackInput {
    job_id: Option<String>,
    status: String,
    result_summary: Option<String>,
    error: Option<String>,
    external_ref: Option<String>,
}

async fn job_callback(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Verify HMAC signature if configured; fallback to bearer token if configured.
    if state.config.event_secret.is_some() || state.config.token.is_some() {
        let hmac_ok = state.config.event_secret.as_deref().is_some_and(|secret| {
            let sig_hdr = headers
                .get("X-Astmora-Signature-256")
                .or_else(|| headers.get("x-astmora-signature-256"))
                .and_then(|v| v.to_str().ok())
                .map(str::trim);
            if let Some(hdr) = sig_hdr {
                let supplied = hdr.strip_prefix("sha256=").unwrap_or(hdr);
                let expected = hmac_sha256_hex(secret, &body);
                constant_time_eq(
                    supplied.to_ascii_lowercase().as_bytes(),
                    expected.as_bytes(),
                )
            } else {
                false
            }
        });
        let token_ok = state.config.token.as_deref().is_some_and(|expected| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|r| r.strip_prefix("Bearer "))
                .map(str::trim)
                .is_some_and(|t| constant_time_eq(t.as_bytes(), expected.as_bytes()))
        });
        if !hmac_ok && !token_ok {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "callback signature or bearer token verification failed" })),
            )
                .into_response();
        }
    }

    let payload: JobCallbackInput = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("invalid JSON callback payload: {e}") })),
            )
                .into_response();
        }
    };

    let item_opt = if let Some(ext_ref) = payload.external_ref.as_deref() {
        let lookup = ext_ref
            .trim()
            .strip_prefix("astmora-pm:item:")
            .unwrap_or(ext_ref.trim());
        state.store.get_item(lookup).ok()
    } else {
        None
    }
    .or_else(|| {
        payload
            .job_id
            .as_deref()
            .and_then(|jid| state.store.find_item_by_linked_job(jid).ok().flatten())
    });

    let Some(item) = item_opt else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "matching work item not found for callback" })),
        )
            .into_response();
    };

    let norm_status = payload.status.trim().to_ascii_lowercase();
    let is_success = matches!(norm_status.as_str(), "done" | "succeeded" | "completed");
    let mut comment_lines = vec![format!(
        "Astmora job callback{} -> status: `{}`",
        payload
            .job_id
            .as_deref()
            .map(|j| format!(" ({j})"))
            .unwrap_or_default(),
        payload.status
    )];
    if let Some(summary) = payload.result_summary.as_deref().filter(|s| !s.trim().is_empty()) {
        comment_lines.push(format!("Summary: {}", summary.trim()));
    }
    if let Some(err) = payload.error.as_deref().filter(|s| !s.trim().is_empty()) {
        comment_lines.push(format!("Error: {}", err.trim()));
    }
    let _ = state
        .store
        .add_comment(&item.id, "astmora-agent", &comment_lines.join("\n"));

    let updated = if is_success {
        match state.store.update_item(
            &item.id,
            UpdateItemInput {
                status: Some("in_review".to_string()),
                actor: Some("astmora-callback".to_string()),
                ..Default::default()
            },
        ) {
            Ok(u) => u,
            Err(err) => return ApiError(err).into_response(),
        }
    } else {
        item
    };

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "item_id": updated.id,
            "seq_key": updated.seq_key,
            "status": updated.status
        })),
    )
        .into_response()
}

#[derive(Debug, Default, Deserialize)]
struct TestCaseFilterQuery {
    project_id: Option<String>,
    item_id: Option<String>,
}

async fn list_test_cases(
    State(state): State<Arc<AppState>>,
    Query(q): Query<TestCaseFilterQuery>,
) -> Result<Json<Value>, ApiError> {
    let test_cases = state
        .store
        .list_test_cases(q.project_id.as_deref(), q.item_id.as_deref())?;
    Ok(Json(json!({ "test_cases": test_cases })))
}

async fn create_test_case(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Json(mut input): Json<UpsertTestCaseInput>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    if input.last_run_by.is_none() && caller.sso_authenticated {
        input.last_run_by = Some(caller.handle_or_name());
    }
    match state.store.upsert_test_case(input) {
        Ok(test_case) => {
            state.broadcast_event(
                "testcase_changed",
                Some(&test_case.project_id),
                &caller.handle_or_name(),
            );
            (StatusCode::CREATED, Json(json!({ "test_case": test_case }))).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn update_test_case(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Path(id): Path<String>,
    Json(mut input): Json<UpdateTestCaseInput>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    if input.last_run_by.is_none() && caller.sso_authenticated {
        input.last_run_by = Some(caller.handle_or_name());
    }
    match state.store.update_test_case(&id, input) {
        Ok(test_case) => {
            state.broadcast_event(
                "testcase_changed",
                Some(&test_case.project_id),
                &caller.handle_or_name(),
            );
            Json(json!({ "test_case": test_case })).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn delete_test_case(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    match state.store.delete_test_case(&id) {
        Ok(()) => {
            state.broadcast_event("testcase_changed", None, &caller.handle_or_name());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

async fn seed_demo(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<CallerContext>,
) -> Response {
    if let Err(resp) = ensure_write(&caller) {
        return resp;
    }
    match state.store.seed_demo_if_empty() {
        Ok(seeded) => {
            state.broadcast_event("project_changed", None, &caller.handle_or_name());
            Json(json!({ "seeded": seeded })).into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}
