use std::path::Path;

use astmora_mesh::proto::{
    CreateGroupRequest, CreateGroupTaskRequest, GroupEventView, GroupMemberRole,
    GroupMemberView, GroupMention, GroupTaskView, GroupView, GroupVisibility, JoinRequestView,
    PostGroupEventRequest, ReviewGroupTaskRequest, ReviewJoinRequestBody, EVENT_MESSAGE,
};
use astmora_server::groups::{GroupSyncReport, GroupTriageDecision};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    cli::GroupAction,
    mesh_ctl::{ensure_local_mesh_daemon, http_client, send_json, short_node_id},
};

#[derive(Debug, Deserialize)]
struct GroupListResp {
    groups: Vec<GroupView>,
}

#[derive(Debug, Deserialize)]
struct GroupMembersResp {
    members: Vec<GroupMemberView>,
}

#[derive(Debug, Deserialize)]
struct JoinRequestsResp {
    requests: Vec<JoinRequestView>,
}

#[derive(Debug, Deserialize)]
struct GroupTasksResp {
    tasks: Vec<GroupTaskView>,
}

fn parse_role(raw: &str) -> Result<GroupMemberRole, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "owner" => Ok(GroupMemberRole::Owner),
        "admin" => Ok(GroupMemberRole::Admin),
        "member" => Ok(GroupMemberRole::Member),
        other => Err(format!("未知群角色 `{other}`（支持 member / admin）")),
    }
}

fn print_json_pretty<T: serde::Serialize>(value: &T) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_owned())
    );
}

pub async fn run_group(home: &Path, base: &str, action: GroupAction) -> Result<(), String> {
    let clean = base.trim().trim_end_matches('/');
    ensure_local_mesh_daemon(home, clean).await?;
    let client = http_client(30)?;

    match action {
        GroupAction::List { public, json: as_json } => {
            let url = if public {
                format!("{clean}/api/groups?scope=public")
            } else {
                format!("{clean}/api/groups")
            };
            let resp: GroupListResp = send_json(client.get(&url), clean, "列出协作群").await?;
            if as_json {
                print_json_pretty(&resp.groups);
                return Ok(());
            }
            if resp.groups.is_empty() {
                println!(
                    "{}",
                    if public {
                        "当前 Hub 暂无公开协作群。"
                    } else {
                        "本机尚未加入任何协作群（可用 `astmora group create <群名>` 创建或 `astmora group ls --public` 发现）。"
                    }
                );
                return Ok(());
            }
            println!(
                "{} ({})：",
                if public {
                    "公开协作群"
                } else {
                    "我的协作群"
                },
                resp.groups.len()
            );
            for g in &resp.groups {
                let vis = match g.visibility {
                    GroupVisibility::Public => "public",
                    GroupVisibility::InviteOnly => "invite-only",
                };
                println!(
                    "  {}  {}  [{vis}]  members={}  latest_seq={}  summary_seq={}",
                    g.id, g.name, g.member_count, g.latest_seq, g.last_summary_seq
                );
            }
            Ok(())
        }
        GroupAction::Create {
            name,
            topic,
            public,
            json: as_json,
        } => {
            let body = CreateGroupRequest {
                name,
                description: topic.unwrap_or_default(),
                visibility: if public {
                    GroupVisibility::Public
                } else {
                    GroupVisibility::InviteOnly
                },
                require_approval: true,
            };
            let group: GroupView = send_json(
                client.post(format!("{clean}/api/groups")).json(&body),
                clean,
                "创建协作群",
            )
            .await?;
            if as_json {
                print_json_pretty(&group);
            } else {
                println!("✓ 已创建协作群 {} (id={})", group.name, group.id);
            }
            Ok(())
        }
        GroupAction::Join {
            group_id,
            message,
            json: as_json,
        } => {
            let jr: JoinRequestView = send_json(
                client
                    .post(format!("{clean}/api/groups/{group_id}/join-requests"))
                    .json(&json!({ "message": message })),
                clean,
                "申请加入协作群",
            )
            .await?;
            if as_json {
                print_json_pretty(&jr);
            } else {
                println!(
                    "✓ 已提交入群申请 {}（状态：{:?}，群：{}）",
                    jr.id, jr.status, jr.group_id
                );
            }
            Ok(())
        }
        GroupAction::Requests {
            group_id,
            json: as_json,
        } => {
            let resp: JoinRequestsResp = send_json(
                client.get(format!("{clean}/api/groups/{group_id}/join-requests")),
                clean,
                "查询入群申请",
            )
            .await?;
            if as_json {
                print_json_pretty(&resp.requests);
                return Ok(());
            }
            if resp.requests.is_empty() {
                println!("协作群 {group_id} 当前没有待处理入群申请。");
                return Ok(());
            }
            println!("协作群 {group_id} 入群申请 ({})：", resp.requests.len());
            for r in &resp.requests {
                println!(
                    "  {}  {} ({})  status={:?}  msg={}",
                    r.id,
                    r.device_name,
                    short_node_id(&r.node_id),
                    r.status,
                    if r.message.is_empty() { "-" } else { &r.message }
                );
            }
            Ok(())
        }
        GroupAction::Approve {
            group_id,
            request_id,
            role,
            json: as_json,
        } => {
            let parsed_role = role.as_deref().map(parse_role).transpose()?;
            let body = ReviewJoinRequestBody {
                approve: true,
                role: parsed_role,
                speak_policy: None,
            };
            let jr: JoinRequestView = send_json(
                client
                    .post(format!(
                        "{clean}/api/groups/{group_id}/join-requests/{request_id}/review"
                    ))
                    .json(&body),
                clean,
                "批准入群申请",
            )
            .await?;
            if as_json {
                print_json_pretty(&jr);
            } else {
                println!(
                    "✓ 已批准入群申请 {}（节点：{}）",
                    jr.id,
                    short_node_id(&jr.node_id)
                );
            }
            Ok(())
        }
        GroupAction::Reject {
            group_id,
            request_id,
            json: as_json,
        } => {
            let body = ReviewJoinRequestBody {
                approve: false,
                role: None,
                speak_policy: None,
            };
            let jr: JoinRequestView = send_json(
                client
                    .post(format!(
                        "{clean}/api/groups/{group_id}/join-requests/{request_id}/review"
                    ))
                    .json(&body),
                clean,
                "拒绝入群申请",
            )
            .await?;
            if as_json {
                print_json_pretty(&jr);
            } else {
                println!("✓ 已拒绝入群申请 {}", jr.id);
            }
            Ok(())
        }
        GroupAction::Members {
            group_id,
            json: as_json,
        } => {
            let resp: GroupMembersResp = send_json(
                client.get(format!("{clean}/api/groups/{group_id}/members")),
                clean,
                "查看群成员",
            )
            .await?;
            if as_json {
                print_json_pretty(&resp.members);
                return Ok(());
            }
            println!("协作群 {group_id} 成员 ({})：", resp.members.len());
            for m in &resp.members {
                let marker = if m.online { "● 在线" } else { "○ 离线" };
                println!(
                    "  {marker}  {}  ({})  role={:?}  speak={:?}",
                    m.device_name,
                    short_node_id(&m.node_id),
                    m.role,
                    m.speak_policy
                );
            }
            Ok(())
        }
        GroupAction::Sync {
            group_id,
            json: as_json,
        } => {
            let report: GroupSyncReport = send_json(
                client.post(format!("{clean}/api/groups/{group_id}/sync")),
                clean,
                "同步协作群事件",
            )
            .await?;
            if as_json {
                print_json_pretty(&report);
            } else {
                let triage_desc = match &report.triage {
                    GroupTriageDecision::Wake { reason, .. } => format!("WAKE: {reason}"),
                    GroupTriageDecision::Skip { reason } => format!("SKIP: {reason}"),
                };
                println!(
                    "群 {} 同步完成：watermark={} -> latest={} | events={} | {}",
                    group_id,
                    report.catchup.watermark_w,
                    report.catchup.latest_seq_l,
                    report.catchup.events.len(),
                    triage_desc
                );
                if !report.untrusted_envelope.is_empty() {
                    println!("{}", report.untrusted_envelope);
                }
            }
            Ok(())
        }
        GroupAction::Post {
            group_id,
            body,
            mentions,
            json: as_json,
        } => {
            let req = PostGroupEventRequest {
                kind: EVENT_MESSAGE.into(),
                task_id: None,
                body,
                payload: json!({}),
                mentions: mentions
                    .into_iter()
                    .map(|node_id| GroupMention {
                        node_id,
                        agent_id: None,
                    })
                    .collect(),
                artifact: None,
            };
            let ev: GroupEventView = send_json(
                client
                    .post(format!("{clean}/api/groups/{group_id}/events"))
                    .json(&req),
                clean,
                "发送群消息",
            )
            .await?;
            if as_json {
                print_json_pretty(&ev);
            } else {
                println!("✓ 已发送到群 {} (seq={})", ev.group_id, ev.seq);
            }
            Ok(())
        }
        GroupAction::Tasks {
            group_id,
            json: as_json,
        } => {
            let resp: GroupTasksResp = send_json(
                client.get(format!("{clean}/api/groups/{group_id}/tasks")),
                clean,
                "查询群任务",
            )
            .await?;
            if as_json {
                print_json_pretty(&resp.tasks);
                return Ok(());
            }
            if resp.tasks.is_empty() {
                println!("协作群 {group_id} 暂无任务。");
                return Ok(());
            }
            println!("协作群 {group_id} 任务 ({})：", resp.tasks.len());
            for t in &resp.tasks {
                println!(
                    "  {}  [{:?}]  {}  assignee={}",
                    t.id,
                    t.status,
                    t.title,
                    t.assignee_node_id
                        .as_deref()
                        .map(short_node_id)
                        .unwrap_or_else(|| "-".into())
                );
            }
            Ok(())
        }
        GroupAction::TaskCreate {
            group_id,
            title,
            description,
            capability,
            target_node_id,
            json: as_json,
        } => {
            let body = CreateGroupTaskRequest {
                title,
                description: description.unwrap_or_default(),
                required_capability: capability,
                target_node_id: target_node_id.clone(),
                claim_ttl_secs: None,
                mentions: target_node_id
                    .into_iter()
                    .map(|node_id| GroupMention {
                        node_id,
                        agent_id: None,
                    })
                    .collect(),
            };
            let task: GroupTaskView = send_json(
                client
                    .post(format!("{clean}/api/groups/{group_id}/tasks"))
                    .json(&body),
                clean,
                "创建群任务",
            )
            .await?;
            if as_json {
                print_json_pretty(&task);
            } else {
                println!("✓ 已创建任务 {} ({})", task.id, task.title);
            }
            Ok(())
        }
        GroupAction::TaskClaim {
            group_id,
            task_id,
            lease_secs,
            json: as_json,
        } => {
            let body = json!({
                "lease_secs": lease_secs,
                // Human owner directly invoked the CLI command.
                "require_owner_approval": false
            });
            let task: GroupTaskView = send_json(
                client
                    .post(format!(
                        "{clean}/api/groups/{group_id}/tasks/{task_id}/claim"
                    ))
                    .json(&body),
                clean,
                "认领群任务",
            )
            .await?;
            if as_json {
                print_json_pretty(&task);
            } else {
                println!("✓ 已认领任务 {}（status={:?}）", task.id, task.status);
            }
            Ok(())
        }
        GroupAction::TaskSubmit {
            group_id,
            task_id,
            summary,
            artifact_path,
            json: as_json,
        } => {
            let body = json!({
                "summary": summary,
                "output": Value::Object(Default::default()),
                "artifact_path": artifact_path.map(|p| p.to_string_lossy().into_owned()),
                // Human owner directly invoked the CLI command.
                "require_owner_approval": false
            });
            let task: GroupTaskView = send_json(
                client
                    .post(format!(
                        "{clean}/api/groups/{group_id}/tasks/{task_id}/submit"
                    ))
                    .json(&body),
                clean,
                "提交群任务结果",
            )
            .await?;
            if as_json {
                print_json_pretty(&task);
            } else {
                println!("✓ 已提交任务 {}（status={:?}）", task.id, task.status);
            }
            Ok(())
        }
        GroupAction::TaskReview {
            group_id,
            task_id,
            accept,
            note,
            json: as_json,
        } => {
            let body = ReviewGroupTaskRequest { accept, note };
            let task: GroupTaskView = send_json(
                client
                    .post(format!(
                        "{clean}/api/groups/{group_id}/tasks/{task_id}/review"
                    ))
                    .json(&body),
                clean,
                "验收群任务",
            )
            .await?;
            if as_json {
                print_json_pretty(&task);
            } else {
                println!("✓ 任务 {} 验收结果：{:?}", task.id, task.status);
            }
            Ok(())
        }
    }
}
