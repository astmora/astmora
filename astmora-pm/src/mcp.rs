use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::store::{
    CreateItemInput, CreateMilestoneInput, CreateProjectInput, ListItemsFilter, PmError, PmStore,
    UpdateItemInput, UpsertTestCaseInput,
};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    #[serde(default)]
    pub jsonrpc: Option<String>,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

fn rpc_ok(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        })),
    )
        .into_response()
}

fn rpc_err(id: Value, code: i64, message: impl Into<String>) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message.into(),
            },
        })),
    )
        .into_response()
}

fn tool_ok(val: Value) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string()),
        }],
        "isError": false,
    })
}

fn tool_err(msg: impl Into<String>) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": msg.into(),
        }],
        "isError": true,
    })
}

pub fn mcp_tools_catalog() -> Value {
    json!([
        {
            "name": "pm_list_projects",
            "description": "List all projects in Astmora PM, optionally filtered by status ('active' or 'archived').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["active", "archived"] }
                }
            }
        },
        {
            "name": "pm_create_project",
            "description": "Create a new PM project with a short uppercase key (e.g. 'AST', 'WEB').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string" },
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "lead": { "type": "string" }
                },
                "required": ["key", "name"]
            }
        },
        {
            "name": "pm_list_items",
            "description": "Query work items (tasks, bugs, stories, epics) by project, status, priority, kind, milestone, assignee, or text search.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID or key (e.g. AST)" },
                    "status": { "type": "string", "enum": ["backlog", "todo", "in_progress", "in_review", "done", "cancelled"] },
                    "priority": { "type": "string", "enum": ["p0", "p1", "p2", "p3"] },
                    "kind": { "type": "string", "enum": ["task", "bug", "story", "epic"] },
                    "milestone_id": { "type": "string" },
                    "assignee": { "type": "string" },
                    "search": { "type": "string" }
                }
            }
        },
        {
            "name": "pm_get_item",
            "description": "Get full details of a work item (by UUID or seq_key like 'AST-1'), including comments, test cases, and activities.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_id": { "type": "string", "description": "Item UUID or seq_key like AST-1" }
                },
                "required": ["item_id"]
            }
        },
        {
            "name": "pm_create_item",
            "description": "Create a new work item in a project (auto-assigns seq_key like AST-12).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID or key" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "kind": { "type": "string", "enum": ["task", "bug", "story", "epic"] },
                    "status": { "type": "string", "enum": ["backlog", "todo", "in_progress", "in_review", "done", "cancelled"] },
                    "priority": { "type": "string", "enum": ["p0", "p1", "p2", "p3"] },
                    "assignee": { "type": "string" },
                    "reporter": { "type": "string" },
                    "milestone_id": { "type": "string" },
                    "labels": { "type": "array", "items": { "type": "string" } },
                    "start_date": { "type": "string", "description": "YYYY-MM-DD" },
                    "due_date": { "type": "string", "description": "YYYY-MM-DD" },
                    "estimate_hours": { "type": "number" }
                },
                "required": ["project_id", "title"]
            }
        },
        {
            "name": "pm_update_item",
            "description": "Update an existing work item's fields (status, priority, assignee, dates, description, milestone, etc.).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_id": { "type": "string", "description": "Item UUID or seq_key like AST-1" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "kind": { "type": "string", "enum": ["task", "bug", "story", "epic"] },
                    "status": { "type": "string", "enum": ["backlog", "todo", "in_progress", "in_review", "done", "cancelled"] },
                    "priority": { "type": "string", "enum": ["p0", "p1", "p2", "p3"] },
                    "assignee": { "type": "string" },
                    "milestone_id": { "type": ["string", "null"] },
                    "labels": { "type": "array", "items": { "type": "string" } },
                    "start_date": { "type": ["string", "null"] },
                    "due_date": { "type": ["string", "null"] },
                    "estimate_hours": { "type": ["number", "null"] },
                    "position": { "type": "integer" },
                    "actor": { "type": "string" }
                },
                "required": ["item_id"]
            }
        },
        {
            "name": "pm_add_comment",
            "description": "Add a progress/review comment to a work item.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_id": { "type": "string", "description": "Item UUID or seq_key like AST-1" },
                    "body": { "type": "string" },
                    "author": { "type": "string" }
                },
                "required": ["item_id", "body"]
            }
        },
        {
            "name": "pm_list_milestones",
            "description": "List milestones with completion counts and progress percentages.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" }
                }
            }
        },
        {
            "name": "pm_create_milestone",
            "description": "Create a project milestone / release target.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "due_date": { "type": "string", "description": "YYYY-MM-DD" }
                },
                "required": ["project_id", "title"]
            }
        },
        {
            "name": "pm_list_testcases",
            "description": "List QA test cases, filtered optionally by project_id or linked item_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "item_id": { "type": "string" }
                }
            }
        },
        {
            "name": "pm_upsert_testcase",
            "description": "Create a new QA test case or update an existing test case / record execution status (draft/passed/failed/blocked).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Existing test case UUID or case_key (e.g. TC-1) when updating" },
                    "project_id": { "type": "string" },
                    "item_id": { "type": "string" },
                    "title": { "type": "string" },
                    "steps": { "type": "string" },
                    "expected": { "type": "string" },
                    "status": { "type": "string", "enum": ["draft", "passed", "failed", "blocked"] },
                    "last_run_by": { "type": "string" }
                },
                "required": ["project_id", "title"]
            }
        },
        {
            "name": "pm_project_summary",
            "description": "Compute comprehensive project metrics: status/priority/kind/assignee breakdowns, overdue count, QA pass summary, milestone progress, and recent activities.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID or key (e.g. AST)" }
                },
                "required": ["project_id"]
            }
        }
    ])
}

pub async fn handle_mcp_request(state: Arc<AppState>, req: JsonRpcRequest) -> Response {
    if req.method.starts_with("notifications/") || req.id.is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    let id = req.id.unwrap_or(Value::Null);

    match req.method.as_str() {
        "initialize" => {
            let protocol_version = req
                .params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("2025-03-26");
            rpc_ok(
                id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "astmora-pm",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => rpc_ok(id, json!({ "tools": mcp_tools_catalog() })),
        "tools/call" => {
            let name = match req.params.get("name").and_then(|v| v.as_str()) {
                Some(n) => n,
                None => return rpc_err(id, -32602, "missing tools/call params.name"),
            };
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let res = dispatch_tool(&state.store, name, args);
            match res {
                Ok(val) => rpc_ok(id, tool_ok(val)),
                Err(PmError::InvalidInput(msg)) => rpc_ok(id, tool_err(msg)),
                Err(PmError::NotFound(msg)) => rpc_ok(id, tool_err(msg)),
                Err(PmError::Conflict(msg)) => rpc_ok(id, tool_err(msg)),
                Err(other) => rpc_ok(id, tool_err(other.to_string())),
            }
        }
        other => rpc_err(id, -32601, format!("method not found: {other}")),
    }
}

pub fn dispatch_tool(store: &PmStore, name: &str, args: Value) -> Result<Value, PmError> {
    match name {
        "pm_list_projects" => {
            let status_filter = args.get("status").and_then(|v| v.as_str()).map(|s| s.to_ascii_lowercase());
            let mut projects = store.list_projects()?;
            if let Some(st) = status_filter {
                projects.retain(|p| p.status == st);
            }
            Ok(json!({ "projects": projects }))
        }
        "pm_create_project" => {
            let input: CreateProjectInput = serde_json::from_value(args)
                .map_err(|e| PmError::InvalidInput(format!("invalid arguments: {e}")))?;
            let project = store.create_project(input)?;
            Ok(json!({ "project": project }))
        }
        "pm_list_items" => {
            let filter: ListItemsFilter = serde_json::from_value(args)
                .map_err(|e| PmError::InvalidInput(format!("invalid arguments: {e}")))?;
            let items = store.list_items(&filter)?;
            Ok(json!({ "items": items, "count": items.len() }))
        }
        "pm_get_item" => {
            let item_id = args
                .get("item_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| PmError::InvalidInput("item_id is required".into()))?;
            let detail = store.get_item_detail(item_id)?;
            Ok(serde_json::to_value(detail).unwrap_or(Value::Null))
        }
        "pm_create_item" => {
            let input: CreateItemInput = serde_json::from_value(args)
                .map_err(|e| PmError::InvalidInput(format!("invalid arguments: {e}")))?;
            let item = store.create_item(input)?;
            Ok(json!({ "item": item }))
        }
        "pm_update_item" => {
            let item_id = args
                .get("item_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| PmError::InvalidInput("item_id is required".into()))?
                .to_string();
            let input: UpdateItemInput = serde_json::from_value(args)
                .map_err(|e| PmError::InvalidInput(format!("invalid arguments: {e}")))?;
            let item = store.update_item(&item_id, input)?;
            Ok(json!({ "item": item }))
        }
        "pm_add_comment" => {
            let item_id = args
                .get("item_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| PmError::InvalidInput("item_id is required".into()))?;
            let body = args
                .get("body")
                .and_then(|v| v.as_str())
                .ok_or_else(|| PmError::InvalidInput("body is required".into()))?;
            let author = args.get("author").and_then(|v| v.as_str()).unwrap_or("ai-agent");
            let comment = store.add_comment(item_id, author, body)?;
            Ok(json!({ "comment": comment }))
        }
        "pm_list_milestones" => {
            let pid = args.get("project_id").and_then(|v| v.as_str());
            let milestones = store.list_milestones(pid)?;
            Ok(json!({ "milestones": milestones }))
        }
        "pm_create_milestone" => {
            let input: CreateMilestoneInput = serde_json::from_value(args)
                .map_err(|e| PmError::InvalidInput(format!("invalid arguments: {e}")))?;
            let milestone = store.create_milestone(input)?;
            Ok(json!({ "milestone": milestone }))
        }
        "pm_list_testcases" => {
            let pid = args.get("project_id").and_then(|v| v.as_str());
            let iid = args.get("item_id").and_then(|v| v.as_str());
            let test_cases = store.list_test_cases(pid, iid)?;
            Ok(json!({ "test_cases": test_cases }))
        }
        "pm_upsert_testcase" => {
            let input: UpsertTestCaseInput = serde_json::from_value(args)
                .map_err(|e| PmError::InvalidInput(format!("invalid arguments: {e}")))?;
            let test_case = store.upsert_test_case(input)?;
            Ok(json!({ "test_case": test_case }))
        }
        "pm_project_summary" => {
            let pid = args
                .get("project_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| PmError::InvalidInput("project_id is required".into()))?;
            let summary = store.project_summary(pid)?;
            Ok(serde_json::to_value(summary).unwrap_or(Value::Null))
        }
        unknown => Err(PmError::InvalidInput(format!("unknown tool: {unknown}"))),
    }
}
