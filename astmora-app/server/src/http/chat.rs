use std::convert::Infallible;

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::sse::{Event, KeepAlive, Sse},
    Extension, Json,
};
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::{wrappers::UnboundedReceiverStream, StreamExt};

use crate::{
    daemon::DaemonManager,
    llm::ImageAttachment,
    runtime::{Runtime, RuntimeEvent, TurnRequest},
};

use super::{files, normalize_session_id, ws, ApiError, AppState};

#[derive(Debug, Deserialize)]
pub(super) struct ChatBody {
    message: String,
    #[serde(default, alias = "session")]
    session_id: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
    #[serde(default)]
    attachment_paths: Vec<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    interrupt: bool,
    #[serde(default)]
    steer: bool,
    #[serde(default)]
    origin_device_id: Option<String>,
    #[serde(default)]
    origin_device_name: Option<String>,
    #[serde(default)]
    origin_platform: Option<String>,
}


#[derive(Debug, Deserialize)]
pub(super) struct StopBody {
    #[serde(default, alias = "session")]
    session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct SteerBody {
    message: String,
    #[serde(default, alias = "session")]
    session_id: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
    #[serde(default)]
    attachment_paths: Vec<String>,
    #[serde(default)]
    origin_device_id: Option<String>,
    #[serde(default)]
    origin_device_name: Option<String>,
    #[serde(default)]
    origin_platform: Option<String>,
}


/// Extract relative workspace paths referenced as `/api/files/download?path=...` inside a chat
/// message so Android chat photos & overlay screenshots automatically hydrate into multimodal
/// `ImageAttachment`s even when the client only embedded markdown/text attachment URLs.
fn extract_download_attachment_paths(message: &str) -> Vec<String> {
    let marker = "/api/files/download?path=";
    let mut out = Vec::new();
    let mut rest = message;
    while let Some(pos) = rest.find(marker) {
        let after = &rest[pos + marker.len()..];
        let end = after
            .find(|c: char| {
                c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '<' | '>' | '&')
            })
            .unwrap_or(after.len());
        let raw_encoded = &after[..end];
        let decoded = percent_decode_utf8(raw_encoded);
        let trimmed = decoded.trim();
        if !trimmed.is_empty() && !out.iter().any(|p| p == trimmed) {
            out.push(trimmed.to_owned());
        }
        rest = &after[end..];
    }
    out
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn collect_message_images(
    workspace_root: &std::path::Path,
    message: &str,
    mut images: Vec<ImageAttachment>,
    mut attachment_paths: Vec<String>,
) -> Vec<ImageAttachment> {
    for inferred in extract_download_attachment_paths(message) {
        if !attachment_paths.iter().any(|p| p == &inferred) {
            attachment_paths.push(inferred);
        }
    }
    if !attachment_paths.is_empty() {
        images.extend(files::load_workspace_images(
            workspace_root,
            &attachment_paths,
        ));
    }
    images
}

fn resolve_origin_device(
    headers: &HeaderMap,
    body_id: Option<&str>,
    body_name: Option<&str>,
    body_platform: Option<&str>,
) -> Option<crate::runtime::TurnOriginDevice> {
    let header_str = |key: &str| -> Option<String> {
        headers
            .get(key)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .map(ToOwned::to_owned)
    };
    let clean = |v: Option<&str>| -> Option<String> {
        v.map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .map(ToOwned::to_owned)
    };
    let device_id = clean(body_id).or_else(|| header_str("x-astmora-origin-device-id"))?;
    let device_name = clean(body_name).or_else(|| header_str("x-astmora-origin-device-name"));
    let platform = clean(body_platform).or_else(|| header_str("x-astmora-origin-platform"));
    Some(crate::runtime::TurnOriginDevice {
        device_id,
        device_name,
        platform,
    })
}

/// Single-Brain v5 0-Token chat router for `intelligence-hub` Front Desk tabs (`main` / `chat-*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HubChatRoute {
    /// Ultra-thin Front Desk (7 lightweight tools): trivial greeting, time/date/weather, short
    /// acknowledgment, or pure read-only host-health briefing (`hub_briefing`).
    FrontDeskFast,
    /// Single True Brain (`intelligence-hub:brain-ops`): P0 OwnerLive preemption, cross-tab/cross-device
    /// continuous memory, read-only code/web/KB inspection, and unified `dispatch_work`.
    SingleBrainP0,
}

/// Pure 0-Token allowlist classifier deciding whether a `intelligence-hub` Front Desk message
/// should stay on the ultra-thin 7-tool Front Desk (`FrontDeskFast`) or pass directly into the
/// Single True Brain (`brain-ops`, `SingleBrainP0`).
///
/// Allowlist-first design guarantees zero split-brain on real work or cross-tab follow-ups:
/// only stateless greetings/time/weather and pure host-health status checks stay on Front Desk;
/// EVERYTHING else (code, files, fixes, memory follow-ups, research, images, tasks) goes straight
/// to `brain-ops`.
pub(crate) fn classify_hub_front_desk_route(message: &str, has_images: bool) -> HubChatRoute {
    if has_images {
        return HubChatRoute::SingleBrainP0;
    }
    let trimmed = message
        .trim()
        .strip_prefix("[语音]")
        .unwrap_or(message.trim())
        .trim();
    if trimmed.is_empty() {
        return HubChatRoute::FrontDeskFast;
    }
    let char_len = trimmed.chars().count();
    if char_len > 140 {
        return HubChatRoute::SingleBrainP0;
    }
    let lower = trimmed.to_ascii_lowercase();

    // Any code/file/edit/debug/task/memory-continuation cue ALWAYS goes to Single True Brain.
    const DEEP_CUES: &[&str] = &[
        ".rs", ".ts", ".tsx", ".py", ".js", ".json", ".toml", ".sql", ".sh", ".md", ".yaml",
        ".yml", "/home/", "/tmp/", "src/", "astmora-core", "astmora-app", "gatekeeper",
        "dispatch_work", "session_open", "worktree", "critic", "git ", "cargo", "pytest", "npm ",
        "curl ", "ssh ", "docker", "bug", "fix", "patch", "diff", "commit", "refactor", "audit",
        "redis", "mysql", "postgres", "ttl", "缓存", "代码", "源码", "函数", "行号", "文件",
        "日志", "堆栈", "报错", "修复", "修改", "改一下", "改成", "重构", "审计", "排查", "定位",
        "实现", "编写", "写个", "脚本", "创建", "删除", "编译", "测试", "部署", "重启", "回滚",
        "数据库", "接口", "路由", "配置", "搜索", "调研", "查一下", "记住", "记一下", "记录",
        "备忘", "刚才", "之前", "上次", "继续", "上个", "那个", "代号", "计划", "方案", "架构",
        "分析", "优化", "为什么", "怎么改", "帮我改", "帮我修", "帮我写", "派给", "委派",
    ];
    if DEEP_CUES.iter().any(|cue| lower.contains(cue)) {
        return HubChatRoute::SingleBrainP0;
    }

    // Pure read-only host-health / briefing / pending-decision check stays on Front Desk
    // (1 round of `hub_briefing(include_host_health=true)` with 7 ultra-light tools).
    const BRIEFING_CUES: &[&str] = &[
        "运行情况", "运行状态", "体检", "健康状态", "健康检查", "服务状态", "服务端口",
        "端口", "显存", "gpu", "mesh", "待办", "简报", "审批", "待拍板", "待确认", "负载",
    ];
    if char_len <= 120 && BRIEFING_CUES.iter().any(|cue| lower.contains(cue)) {
        return HubChatRoute::FrontDeskFast;
    }

    // Pure time / date / weather queries (<= 28 chars).
    const TIME_WEATHER_CUES: &[&str] = &[
        "几点", "什么时间", "当前时间", "现在时间", "几号", "星期几", "周几", "天气", "报时",
    ];
    if char_len <= 28 && TIME_WEATHER_CUES.iter().any(|cue| lower.contains(cue)) {
        return HubChatRoute::FrontDeskFast;
    }

    // Pure short greetings / acknowledgments ONLY (<= 14 chars, so words like "收到" or "好的"
    // embedded inside a real instruction never hijack the turn onto Front Desk).
    let stripped = lower.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '。' | '！' | '？' | '!' | '?' | '.' | ',' | '，' | '~' | '～')
    });
    if stripped.chars().count() <= 14 {
        const PURE_GREETINGS: &[&str] = &[
            "hi", "hello", "hey", "ok", "okay", "ping", "早", "嗯", "好", "好的", "收到", "明白",
            "谢谢", "感谢", "辛苦了", "你好", "您好", "早上好", "早安", "午安", "晚上好", "晚安",
            "在吗", "在不在", "傻妞", "哈哈", "测试",
        ];
        if PURE_GREETINGS
            .iter()
            .any(|g| stripped == *g || stripped == format!("傻妞{g}") || stripped == format!("{g}傻妞"))
        {
            return HubChatRoute::FrontDeskFast;
        }
    }

    HubChatRoute::SingleBrainP0
}

/// Mirror a completed `(User, Assistant)` exchange executed on an agent's Single True Brain
/// (`brain-ops` or a concurrent `bg-live-*` auto-fork) back into the caller's tab (`main`/`chat-*`).
/// Returns the persisted `(user_seq, assistant_seq)` in the mirrored tab session so SSE `Done`
/// events can report the tab's real `assistant_seq`.
pub(crate) async fn mirror_single_brain_exchange_to_tab(
    runtime: &Runtime,
    agent_id: &str,
    caller_session_id: &str,
    user_message: &str,
    assistant_reply: &str,
    started_at: chrono::DateTime<chrono::Utc>,
) -> (Option<i64>, Option<i64>) {
    let tab_sid = caller_session_id.trim();
    if tab_sid.is_empty() || tab_sid == crate::domain::BRAIN_OPS_SESSION_ID {
        return (None, None);
    }
    runtime
        .append_exchange_serialized_with_seqs(
            agent_id,
            tab_sid,
            user_message,
            assistant_reply,
            "single_brain_p0_mirror",
            started_at,
        )
        .await
        .unwrap_or((None, None))
}

/// Background Auto Squash Merge: folds a completed concurrent `bg-live-*` branch exchange back
/// into `(agent_id, brain-ops)` (serialized on `brain-ops`'s `session_turn_lock` so an
/// in-flight primary turn is NEVER clobbered) and logs the merge into `shared_memory`.
pub(crate) fn spawn_live_branch_squash_merge(
    runtime: Runtime,
    agent_id: String,
    caller_tab_sid: String,
    branch_sid: String,
    user_message: String,
    assistant_reply: String,
    started_at: chrono::DateTime<chrono::Utc>,
) {
    tokio::spawn(async move {
        let tagged_user = format!("[并发窗口 {caller_tab_sid}] {user_message}");
        let _ = runtime
            .append_exchange_serialized(
                &agent_id,
                crate::domain::BRAIN_OPS_SESSION_ID,
                &tagged_user,
                &assistant_reply,
                "single_brain_live_fork_merge",
                started_at,
            )
            .await;
        let summary_preview: String = assistant_reply.trim().chars().take(240).collect();
        let _ = runtime
            .shared_memory()
            .record_merge(astmora_core::domain::NewBranchMerge {
                agent_id,
                parent_session_id: crate::domain::BRAIN_OPS_SESSION_ID.to_owned(),
                branch_session_id: branch_sid,
                role: "live_branch".to_owned(),
                status: astmora_core::domain::BranchMergeStatus::Done,
                merge_mode: astmora_core::domain::BranchMergeMode::Silent,
                summary: format!("[{caller_tab_sid}] {summary_preview}"),
                facts: Vec::new(),
                artifacts: Vec::new(),
            });
    });
}

pub(super) async fn agent_chat_sse(
    State(state): State<AppState>,
    Extension(mesh): Extension<crate::mesh::MeshManager>,
    Extension(daemon): Extension<DaemonManager>,
    hub_control: Option<Extension<crate::hub_control::HubControlService>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<ChatBody>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let agent = state.runtime.agents().get(&id)?;
    let port = daemon.loopback_port();
    for hint in [body.model.as_deref(), agent.model.as_deref()]
        .into_iter()
        .flatten()
    {
        if crate::compute_share::parse_share_model_id(hint).is_some() {
            let _ = crate::compute_share::ensure_share_model(&state, &mesh, port, hint).await;
        }
    }
    let images = collect_message_images(
        &state.workspace_root,
        &body.message,
        body.images,
        body.attachment_paths,
    );
    if body.message.trim().is_empty() && images.is_empty() {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            message: "message cannot be empty".into(),
        });
    }

    let (tx, rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let runtime = state.runtime.clone();
    let session_id = normalize_session_id(body.session_id.as_deref(), &id);
    let hub_ctrl = hub_control.map(|Extension(hc)| hc);
    let origin_device = resolve_origin_device(
        &headers,
        body.origin_device_id.as_deref(),
        body.origin_device_name.as_deref(),
        body.origin_platform.as_deref(),
    );
    runtime.set_session_origin_device(&id, &session_id, origin_device.clone());

    let is_hub = id == crate::domain::HUB_AGENT_ID;
    let is_front_tab =
        session_id == crate::domain::MAIN_SESSION_ID || session_id.starts_with("chat-");
    let is_direct_brain = session_id == crate::domain::BRAIN_OPS_SESSION_ID;
    // Universal Single-Brain v6:
    // - `intelligence-hub`: pure greetings/time/host-health stay on the 7-tool Front Desk
    //   (+ 0-latency mirror into `brain-ops`); everything else passes straight into `brain-ops`.
    // - ALL specialist agents: every interactive window (`main` / `chat-*`) passes directly into
    //   that specialist's Single True Brain (`brain-ops`) or concurrent `bg-live-*` auto-fork!
    let route_to_single_brain = is_front_tab
        && runtime.runtime_policy().split_front_back_planes
        && (!is_hub
            || classify_hub_front_desk_route(&body.message, !images.is_empty())
                == HubChatRoute::SingleBrainP0);

    // Steer active turn (routing cleanly to either `brain-ops` or a concurrent `bg-live-*` fork).
    let bridged_steer_target = if is_front_tab {
        hub_ctrl
            .as_ref()
            .and_then(|hc| hc.resolve_p0_bridge_target(&id, &session_id))
            .filter(|exec_sid| runtime.is_session_running(&id, exec_sid))
    } else {
        None
    };
    if body.steer
        && !body.interrupt
        && (bridged_steer_target.is_some() || runtime.is_session_running(&id, &session_id))
    {
        let target_sid = bridged_steer_target
            .as_deref()
            .unwrap_or(session_id.as_str());
        let preview = body.message.trim().to_owned();
        let queue_len = runtime.steer(&id, target_sid, body.message, images);
        let _ = tx.send(RuntimeEvent::SteerQueued {
            session_id,
            message: preview,
            pending_count: queue_len,
        });
        drop(tx);
    } else if route_to_single_brain {
        if body.interrupt {
            let prev_target = hub_ctrl
                .as_ref()
                .and_then(|hc| hc.resolve_p0_bridge_target(&id, &session_id))
                .unwrap_or_else(|| crate::domain::BRAIN_OPS_SESSION_ID.to_owned());
            let _ = runtime.stop(&id, &prev_target);
        }
        let (exec_sid, is_auto_fork, p0_guard) = match hub_ctrl
            .as_ref()
            .map(|hc| hc.acquire_p0_exec_target(&id, &session_id))
        {
            Some(crate::hub_control::P0ExecAllocation::PrimaryBrain { guard }) => (
                crate::domain::BRAIN_OPS_SESSION_ID.to_owned(),
                false,
                Some(guard),
            ),
            Some(crate::hub_control::P0ExecAllocation::AutoFork {
                branch_session_id,
                guard,
            }) => (branch_session_id, true, Some(guard)),
            None => (crate::domain::BRAIN_OPS_SESSION_ID.to_owned(), false, None),
        };
        runtime.set_session_origin_device(&id, &exec_sid, origin_device);
        let target_agent_id = id.clone();
        let caller_sid = session_id.clone();
        let user_msg = body.message.clone();
        let started_at = chrono::Utc::now();
        let req = TurnRequest {
            agent_id: id,
            session_id: exec_sid.clone(),
            message: body.message,
            images,
            model_override: body.model,
        };
        tokio::spawn(async move {
            let _p0_guard = p0_guard;
            if is_auto_fork {
                if let Err(err) = runtime
                    .create_live_branch_session(&target_agent_id, &exec_sid)
                    .await
                {
                    let _ = tx.send(RuntimeEvent::Error {
                        session_id: caller_sid,
                        message: format!("create concurrent live branch failed: {err}"),
                    });
                    return;
                }
            } else {
                let _ = runtime
                    .sessions()
                    .load_or_create_hub_mind(&target_agent_id, crate::domain::BRAIN_OPS_SESSION_ID)
                    .await;
            }

            let (brain_tx, mut brain_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
            let sse_tx = tx.clone();
            let fwd_from = exec_sid.clone();
            let fwd_to = caller_sid.clone();
            let forward_handle = tokio::spawn(async move {
                let mut held_done: Option<RuntimeEvent> = None;
                let mut saw_error = false;
                let mut tool_steps = 0usize;
                while let Some(ev) = brain_rx.recv().await {
                    let rewritten = ev.with_rewritten_session_id(&fwd_from, &fwd_to);
                    match &rewritten {
                        RuntimeEvent::Done { .. } => {
                            held_done = Some(rewritten);
                        }
                        RuntimeEvent::Error { .. } => {
                            saw_error = true;
                            let _ = sse_tx.send(rewritten);
                        }
                        RuntimeEvent::ToolResult { .. } => {
                            tool_steps += 1;
                            let _ = sse_tx.send(rewritten);
                        }
                        _ => {
                            let _ = sse_tx.send(rewritten);
                        }
                    }
                }
                (held_done, saw_error, tool_steps)
            });

            let turn_res = runtime.run_turn(req, Some(brain_tx)).await;
            let (held_done, saw_error, tool_steps) = forward_handle
                .await
                .unwrap_or((None, false, 0));
            match turn_res {
                Ok(outcome) => {
                    let (_mirrored_user_seq, mirrored_assistant_seq) =
                        mirror_single_brain_exchange_to_tab(
                            &runtime,
                            &target_agent_id,
                            &caller_sid,
                            &user_msg,
                            &outcome.content,
                            started_at,
                        )
                        .await;
                    if let Some(mut done_ev) = held_done {
                        if let (
                            RuntimeEvent::Done {
                                ref mut assistant_seq,
                                ..
                            },
                            Some(tab_seq),
                        ) = (&mut done_ev, mirrored_assistant_seq)
                        {
                            *assistant_seq = Some(tab_seq);
                        }
                        let _ = tx.send(done_ev);
                    }
                    if is_auto_fork {
                        let _ = runtime.close_session(&target_agent_id, &exec_sid).await;
                        let _ = runtime
                            .sessions()
                            .close_and_remove(&target_agent_id, &exec_sid)
                            .await;
                        spawn_live_branch_squash_merge(
                            runtime.clone(),
                            target_agent_id,
                            caller_sid,
                            exec_sid,
                            user_msg,
                            outcome.content,
                            started_at,
                        );
                    }
                }
                Err(err) => {
                    let err_text = err.to_string();
                    let lower = err_text.to_ascii_lowercase();
                    let is_cancelled = lower.contains("cancel")
                        || lower.contains("stopped")
                        || lower.contains("abort")
                        || err_text.contains("已停止")
                        || err_text.contains("中断");
                    let notice = if is_cancelled {
                        if tool_steps > 0 {
                            format!(
                                "⚠️ 本轮执行已中断（{err_text}；已保留此前完成的 {tool_steps} 次工具调用结果）。直接发送「继续」即可接着往下处理，无需重查。"
                            )
                        } else {
                            format!(
                                "⚠️ 本轮执行已中断（{err_text}）。直接发送「继续」即可重试。"
                            )
                        }
                    } else if tool_steps > 0 {
                        format!(
                            "⚠️ 本轮执行失败：{err_text}（已保留此前完成的 {tool_steps} 次工具调用结果）。直接发送「继续」可接着重试。"
                        )
                    } else {
                        format!("⚠️ 本轮执行失败：{err_text}。直接发送「继续」可重试。")
                    };
                    if !is_auto_fork {
                        let _ = runtime
                            .close_unclosed_turn_with_notice(&target_agent_id, &exec_sid, &notice)
                            .await;
                    }
                    let (_mirrored_user_seq, mirrored_assistant_seq) =
                        mirror_single_brain_exchange_to_tab(
                            &runtime,
                            &target_agent_id,
                            &caller_sid,
                            &user_msg,
                            &notice,
                            started_at,
                        )
                        .await;
                    if !saw_error {
                        let _ = tx.send(RuntimeEvent::Error {
                            session_id: caller_sid.clone(),
                            message: notice.clone(),
                        });
                    }
                    if let Some(mut done_ev) = held_done {
                        if let (
                            RuntimeEvent::Done {
                                ref mut assistant_seq,
                                ..
                            },
                            Some(tab_seq),
                        ) = (&mut done_ev, mirrored_assistant_seq)
                        {
                            *assistant_seq = Some(tab_seq);
                        }
                        let _ = tx.send(done_ev);
                    }
                    if is_auto_fork {
                        let _ = runtime.close_session(&target_agent_id, &exec_sid).await;
                        let _ = runtime
                            .sessions()
                            .close_and_remove(&target_agent_id, &exec_sid)
                            .await;
                    }
                }
            }
        });
    } else {
        if body.interrupt {
            let _ = runtime.stop(&id, &session_id);
        } else if is_direct_brain {
            if let Some(ref hc) = hub_ctrl {
                hc.preempt_agent_brain_for_owner(&id);
            }
        }
        let direct_brain_guard = if is_direct_brain {
            hub_ctrl
                .as_ref()
                .map(|hc| hc.enter_p0_owner_bridge(&id, &session_id))
        } else {
            None
        };
        let mirror_front_desk_to_brain =
            is_hub && is_front_tab && runtime.runtime_policy().split_front_back_planes;
        let user_msg_for_mirror = body.message.clone();
        let tab_sid_for_mirror = session_id.clone();
        let started_at = chrono::Utc::now();
        let req = TurnRequest {
            agent_id: id,
            session_id,
            message: body.message,
            images,
            model_override: body.model,
        };

        tokio::spawn(async move {
            let _p0_guard = direct_brain_guard;
            let turn_res = runtime.run_turn(req, Some(tx)).await;
            // 0-latency post-Done sync: mirror Hub `FrontDeskFast` replies into `brain-ops`
            // so 100% of interactions across ALL tabs share seamless continuity.
            if mirror_front_desk_to_brain {
                if let Ok(outcome) = turn_res {
                    if !outcome.content.trim().is_empty() {
                        let rt_mirror = runtime.clone();
                        let tagged_user =
                            format!("[前台快答 {tab_sid_for_mirror}] {user_msg_for_mirror}");
                        let reply = outcome.content;
                        tokio::spawn(async move {
                            let _ = rt_mirror
                                .append_exchange_serialized(
                                    crate::domain::HUB_AGENT_ID,
                                    crate::domain::BRAIN_OPS_SESSION_ID,
                                    &tagged_user,
                                    &reply,
                                    "front_desk_mirror",
                                    started_at,
                                )
                                .await;
                        });
                    }
                }
            }
        });
    }

    let stream = UnboundedReceiverStream::new(rx).map(|ev| {
        let payload = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
        Ok(Event::default().data(payload))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct SessionStreamResumeQuery {
    #[serde(default)]
    after_seq: u64,
}

/// `GET /api/agent/{id}/sessions/{session_id}/stream?after_seq=<u64>`
/// Replays buffered frames from `RunReplayHub` with `seq > after_seq` and seamlessly tails live
/// frames for the active turn until completion (M2 attach-mode stream resumability).
pub(super) async fn agent_session_stream_resume(
    State(state): State<AppState>,
    Extension(replay_hub): Extension<std::sync::Arc<ws::RunReplayHub>>,
    Path((id, session_id)): Path<(String, String)>,
    Query(query): Query<SessionStreamResumeQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let clean_sid = normalize_session_id(Some(&session_id), &id);

    // Subscribe BEFORE snapshotting so no live frame is missed between replay and live tail.
    let mut live_rx = replay_hub.subscribe();
    let (_max_seq, buffered) = replay_hub.replay_snapshot(&id, &clean_sid);
    let is_active = state.runtime.is_session_active(&id, &clean_sid);

    let (tx, rx) = mpsc::unbounded_channel::<Value>();
    let target_agent = id.clone();
    let target_session = clean_sid.clone();
    let after_seq = query.after_seq;

    tokio::spawn(async move {
        let mut last_sent = after_seq;
        let mut saw_terminal = false;
        for frame in buffered {
            if frame.seq <= last_sent {
                continue;
            }
            last_sent = frame.seq;
            let ty = frame.event.get("type").and_then(Value::as_str).unwrap_or("");
            if ty == "done" || ty == "error" {
                saw_terminal = true;
            }
            if tx
                .send(json!({
                    "seq": frame.seq,
                    "replay": true,
                    "event": frame.event,
                }))
                .is_err()
            {
                return;
            }
        }
        if !is_active || saw_terminal {
            let _ = tx.send(json!({
                "seq": last_sent,
                "replay_end": true,
                "active": false,
            }));
            return;
        }
        let _ = tx.send(json!({
            "seq": last_sent,
            "replay_end": true,
            "active": true,
        }));
        loop {
            match live_rx.recv().await {
                Ok(frame) => {
                    if frame.agent_id != target_agent
                        || frame.session_id != target_session
                        || frame.seq <= last_sent
                    {
                        continue;
                    }
                    last_sent = frame.seq;
                    let ty = frame.event.get("type").and_then(Value::as_str).unwrap_or("");
                    let terminal = ty == "done" || ty == "error";
                    if tx
                        .send(json!({
                            "seq": frame.seq,
                            "replay": false,
                            "event": frame.event,
                        }))
                        .is_err()
                    {
                        return;
                    }
                    if terminal {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });

    let stream = UnboundedReceiverStream::new(rx).map(|val| {
        let payload = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
        Ok(Event::default().data(payload))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

pub(super) async fn steer_agent(
    State(state): State<AppState>,
    hub_control: Option<Extension<crate::hub_control::HubControlService>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<SteerBody>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let images = collect_message_images(
        &state.workspace_root,
        &body.message,
        body.images,
        body.attachment_paths,
    );
    if body.message.trim().is_empty() && images.is_empty() {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            message: "message cannot be empty".into(),
        });
    }
    let session_id = normalize_session_id(body.session_id.as_deref(), &id);
    let target_session_id = hub_control
        .as_ref()
        .and_then(|Extension(hc)| hc.resolve_p0_bridge_target(&id, &session_id))
        .unwrap_or_else(|| session_id.clone());
    if let Some(origin) = resolve_origin_device(
        &headers,
        body.origin_device_id.as_deref(),
        body.origin_device_name.as_deref(),
        body.origin_platform.as_deref(),
    ) {
        state
            .runtime
            .set_session_origin_device(&id, &target_session_id, Some(origin));
    }
    let queue_len = state
        .runtime
        .steer(&id, &target_session_id, body.message, images);
    Ok(Json(json!({
        "ok": true,
        "agent_id": id,
        "session_id": session_id,
        "queued": queue_len > 0,
        "queue_len": queue_len,
    })))
}

pub(super) async fn stop_agent(
    State(state): State<AppState>,
    hub_control: Option<Extension<crate::hub_control::HubControlService>>,
    Path(id): Path<String>,
    body: Option<Json<StopBody>>,
) -> Json<Value> {
    let raw_sid = body.and_then(|Json(b)| b.session_id);
    let session_id = normalize_session_id(raw_sid.as_deref(), &id);
    let bridged_target = hub_control
        .as_ref()
        .and_then(|Extension(hc)| hc.resolve_p0_bridge_target(&id, &session_id));
    let mut stopped = state.runtime.stop(&id, &session_id);
    if let Some(exec_sid) = bridged_target {
        if exec_sid != session_id {
            stopped = state.runtime.stop(&id, &exec_sid) || stopped;
        }
    }
    Json(json!({
        "ok": true,
        "agent_id": id,
        "session_id": session_id,
        "stopped": stopped,
    }))
}
