#![allow(unused_imports)]
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::{Duration, Instant},
};

use axum::{
    extract::{
        ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Extension, Json,
};
use chrono::{DateTime, Datelike, Local, Timelike, Utc};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch, Mutex};
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue as WsHeaderValue, Message as UpstreamWsMsg,
};

use astmora_core::{
    domain::{
        DagStatus, HotSession, NewHistoryEntry, SessionEntry, SessionPlanPhase, SessionPlanState,
    },
    llm::{CompletionRequest, ImageAttachment, LlmClient, LlmMessage, LlmStreamEvent, MessageRole},
    runtime::decision_router::{DecisionRouteInput, IntentRoute, RecentTurnDigest},
};

use crate::{
    bus::{
        NewVoiceCall, VoiceCallKind, VoiceCallStatus, VoiceCallUrgency, DEFAULT_CALL_TIMEOUT_SECS,
        MAX_CALL_TIMEOUT_SECS, MIN_CALL_TIMEOUT_SECS,
    },
    devices::{
        control_tool::{DeviceControlToolProvider, OnlineControlDevice},
        live_control::{ConfirmRequest, LiveConfirmBroker},
        live_motor::MotorEpisodeRegistry,
        live_planner::LivePlannerEvent,
        live_realtime::{
            build_minicpm_omni_input_append, build_minicpm_omni_session_init,
            f32_le_b64_to_pcm16_le_bytes, pcm16_le_bytes_to_f32_le_b64,
            MINICPM_DUPLEX_UNIT_PCM16_BYTES,
        },
        takeover::{ControlMode, DeviceTakeoverArbiter},
    },
    domain::{HUB_AGENT_ID, MAIN_SESSION_ID},
    mesh::MeshManager,
    runtime::{RuntimeEvent, TurnOriginDevice, TurnRequest},
};

use crate::http::{
    audio::{
        apply_robot_dsp_to_audio, is_local_or_private_endpoint, omni_synthesize_pcm16,
        omni_synthesize_pcm16_stream, omni_transcribe_pcm16_16k, resolve_asr_config,
        resolve_asr_transport_mode, resolve_local_omni_audio, resolve_tts_config,
        resolve_voiceprint_settings, synthesize_speech_stream_upstream,
        synthesize_speech_upstream, transcribe_pcm16_http_upstream, wrap_pcm16_as_wav,
        AsrTransportMode, SpeechRequest, LOCAL_OMNI_VOICE_ID,
    },
    robot_voice_dsp::CuteRobotVoiceProcessor,
    ApiError, AppState,
};

use super::*;

pub(super) fn try_instant_local_voice_reply(raw: &str) -> Option<String> {
    let stripped: String = raw
        .trim()
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '，' | ',' | '。' | '.' | '？' | '?' | '！' | '!' | '、' | '~' | '～'
                )
        })
        .collect();
    if stripped.is_empty() || stripped.chars().count() > 16 {
        return None;
    }
    let normalized = stripped
        .trim_start_matches("你好")
        .trim_start_matches("请问")
        .trim_start_matches("帮我看下")
        .trim_start_matches("帮我看一下")
        .trim_start_matches("告诉我")
        .trim_end_matches("简短回答")
        .trim_end_matches("简短说")
        .trim_end_matches("啊")
        .trim_end_matches("呀")
        .trim_end_matches("呢")
        .trim_end_matches("嘛")
        .trim_end_matches("了");

    let now = Local::now();
    if matches!(
        normalized,
        "现在几点" | "几点" | "几点钟" | "现在几点钟" | "现在时间" | "当前时间" | "报时" | "现在是什么时间"
    ) {
        return Some(format!(
            "现在是 {}点{:02}分。",
            now.hour(),
            now.minute()
        ));
    }
    if matches!(
        normalized,
        "今天几号" | "今天是几号" | "今天日期" | "今天星期几" | "今天是星期几" | "今天周几" | "今天是周几" | "今天礼拜几"
    ) {
        let weekday = match now.weekday() {
            chrono::Weekday::Mon => "星期一",
            chrono::Weekday::Tue => "星期二",
            chrono::Weekday::Wed => "星期三",
            chrono::Weekday::Thu => "星期四",
            chrono::Weekday::Fri => "星期五",
            chrono::Weekday::Sat => "星期六",
            chrono::Weekday::Sun => "星期日",
        };
        return Some(format!(
            "今天是 {}月{}日，{}。",
            now.month(),
            now.day(),
            weekday
        ));
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VoiceFastLaneMode {
    Off,
    GreetingOnly,
    Chat,
}

impl VoiceFastLaneMode {
    pub(super) fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "0" | "false" | "off" | "no" | "disabled" => Self::Off,
            "1" | "true" | "on" | "yes" | "chat" | "all" => Self::Chat,
            "greeting" | "greeting_only" | "greetings" => Self::GreetingOnly,
            _ => Self::GreetingOnly,
        }
    }
}

pub(super) fn read_voice_setting(state: &AppState, key: &str) -> Option<String> {
    state.config.get_enabled_value(key).or_else(|| {
        std::env::var(key)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    })
}

pub(super) fn resolve_voice_fast_lane_mode(state: &AppState) -> VoiceFastLaneMode {
    read_voice_setting(state, "ASTMORA_VOICE_FAST_LANE")
        .map(|v| VoiceFastLaneMode::parse(&v))
        .unwrap_or(VoiceFastLaneMode::GreetingOnly)
}

pub(super) fn resolve_voice_fast_model(state: &AppState) -> Option<String> {
    if resolve_voice_fast_lane_mode(state) == VoiceFastLaneMode::Off {
        return None;
    }
    for key in [
        "ASTMORA_VOICE_FAST_MODEL",
        "ASTMORA_CHAT_FAST_MODEL",
        "ASTMORA_PLAN_SCOUT_MODEL",
    ] {
        if let Some(v) = read_voice_setting(state, key) {
            return Some(v);
        }
    }
    None
}

pub(super) fn resolve_voice_fast_reasoning_effort(state: &AppState, is_greeting: bool) -> Option<String> {
    if is_greeting {
        return Some("none".to_owned());
    }
    let configured = read_voice_setting(state, "ASTMORA_VOICE_REASONING_EFFORT")
        .map(|v| v.to_ascii_lowercase())
        .unwrap_or_else(|| "low".to_owned());
    if matches!(configured.as_str(), "inherit" | "default" | "auto") {
        Some("low".to_owned())
    } else {
        Some(configured)
    }
}

pub(super) fn is_pure_voice_greeting(raw: &str) -> bool {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '，' | ','
                        | '。'
                        | '.'
                        | '？'
                        | '?'
                        | '！'
                        | '!'
                        | '、'
                        | '~'
                        | '～'
                        | '呀'
                        | '啊'
                        | '哈'
                        | '哦'
                        | '呐'
                        | '嘛'
                        | '啦'
                        | '呢'
                        | '吧'
                )
        })
        .collect::<String>()
        .to_ascii_lowercase();
    matches!(
        cleaned.as_str(),
        "你好"
            | "您好"
            | "hello"
            | "hi"
            | "hey"
            | "哈喽"
            | "哈咯"
            | "嗨"
            | "喂"
            | "喂喂"
            | "喂喂喂"
            | "在吗"
            | "在么"
            | "在不在"
            | "听得到吗"
            | "能听到吗"
            | "听得见吗"
            | "早上好"
            | "早安"
            | "早"
            | "上午好"
            | "中午好"
            | "下午好"
            | "晚上好"
            | "晚安"
            | "谢谢"
            | "谢谢你"
            | "多谢"
            | "感谢"
            | "辛苦了"
            | "拜拜"
            | "再见"
            | "傻妞"
            | "小牛"
            | "你好傻妞"
            | "傻妞你好"
            | "嗨傻妞"
            | "傻妞在吗"
    )
}

pub(super) fn voice_utterance_needs_tools(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 160 {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("/plan")
        || lower.starts_with("/quick")
        || lower.contains("http://")
        || lower.contains("https://")
    {
        return true;
    }
    const TOOL_OR_ACTION_KEYWORDS: &[&str] = &[
        "项目", "进度", "代码", "源码", "文件", "目录", "日志", "报错", "错误", "bug",
        "git", "分支", "提交", "编译", "构建", "部署", "发布", "测试", "单测", "重启",
        "天气", "气温", "温度", "下雨", "穿什么", "预报",
        "新闻", "热搜", "搜索", "搜一下", "搜一搜", "查一下", "帮我查", "查查", "查询", "联网",
        "看看", "看下", "巡检", "简报", "状态", "配额", "账单", "用量", "监控", "余额", "价格",
        "任务", "队列", "排期", "日程", "提醒", "闹钟", "定时", "调度", "派给", "派单", "委派", "专家", "授权",
        "记住", "记一下", "写进记忆", "写入记忆", "备忘", "忘掉",
        "打开", "关闭", "关掉", "点击", "滑动", "滚动", "截图", "屏幕", "隔离屏", "电脑", "手机",
        "微信", "浏览器", "邮件", "发消息", "发给", "下载", "安装", "删除", "修改", "改一下", "写一个", "运行", "执行",
        "插件", "米家", "智能家居", "设备", "喂食", "喂猫", "喂狗", "出粮",
        "开灯", "关灯", "空调", "扫地", "加湿", "窗帘", "插座", "电视", "音箱",
        "播放", "暂停", "停止", "取消", "批准", "同意", "确认", "继续",
        "你去", "帮我", "替我", "去查", "去问", "去喂", "去开", "去关",
        "连上", "接上", "接入", "控制", "启动", "开关",
        "能不能", "可不可以", "有没有",
        "昨天我们", "刚才那个", "之前那个", "上次那个",
    ];
    TOOL_OR_ACTION_KEYWORDS
        .iter()
        .any(|kw| lower.contains(kw))
}

pub(super) async fn confirm_voice_chat_with_systemone(
    state: &AppState,
    session: &HotSession,
    spoken_text: &str,
    has_active_dag: bool,
    plan_phase: SessionPlanPhase,
) -> bool {
    let router = state.runtime.decision_router();
    let cfg = router.config();
    if !cfg.is_endpoint_configured() {
        return true;
    }

    let recent_turns: Vec<RecentTurnDigest> = session
        .entries
        .iter()
        .rev()
        .filter(|e| {
            matches!(e.role, MessageRole::User | MessageRole::Assistant)
                && !e.content.trim().is_empty()
        })
        .take(3)
        .map(|e| RecentTurnDigest {
            role: match e.role {
                MessageRole::User => "user".to_owned(),
                MessageRole::Assistant => "assistant".to_owned(),
                _ => "other".to_owned(),
            },
            summary: e.content.chars().take(240).collect(),
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();

    let input = DecisionRouteInput {
        user_message: format!("[语音] {spoken_text}"),
        recent_turns,
        has_active_dag,
        plan_phase,
        is_voice: true,
        has_workspace: state.runtime.workspace_root().is_dir(),
        has_images: false,
    };

    let Some(decision) = router.classify(&input).await else {
        return false;
    };
    if decision.route != IntentRoute::Chat
        || !decision.recommended_tool_groups.is_empty()
        || decision.high_risk_flagged
    {
        return false;
    }
    let p_chat = decision
        .route_probabilities
        .get("chat")
        .copied()
        .unwrap_or(decision.confidence);
    p_chat >= cfg.chat_threshold
}

pub(super) async fn persist_voice_turn_to_session(
    state: &AppState,
    agent_id: &str,
    session_id: &str,
    spoken_text: &str,
    assistant_reply: &str,
    started_at: DateTime<Utc>,
) {
    let reply = assistant_reply.trim();
    let user_msg = spoken_text.trim();
    if user_msg.is_empty() || reply.is_empty() {
        return;
    }
    let session = if session_id == MAIN_SESSION_ID {
        state.runtime.sessions().load_or_create_main(agent_id).await
    } else {
        state.runtime.sessions().get(agent_id, session_id).await
    };
    let Ok(session) = session else {
        return;
    };
    let finished_at = Utc::now().max(started_at);
    let user_content = format!("[语音] {user_msg}");
    let mut new_entries = Vec::with_capacity(2);
    if let Ok(seq) = state.runtime.archive().append_with_origin(
        &NewHistoryEntry {
            agent_id,
            session_id: &session.id,
            session_kind: session.kind,
            role: MessageRole::User,
            content: &user_content,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: started_at,
        },
        Some("voice_fast"),
    ) {
        new_entries.push(SessionEntry {
            seq,
            role: MessageRole::User,
            content: user_content,
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: started_at,
        });
    }
    if let Ok(seq) = state.runtime.archive().append_with_origin(
        &NewHistoryEntry {
            agent_id,
            session_id: &session.id,
            session_kind: session.kind,
            role: MessageRole::Assistant,
            content: reply,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: finished_at,
        },
        Some("voice_fast"),
    ) {
        new_entries.push(SessionEntry {
            seq,
            role: MessageRole::Assistant,
            content: reply.to_owned(),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: finished_at,
        });
    }
    if !new_entries.is_empty() {
        let _ = state
            .runtime
            .sessions()
            .append_out_of_band_entries(agent_id, &session.id, new_entries)
            .await;
    }
    if session.id != crate::domain::BRAIN_OPS_SESSION_ID
        && state.runtime.runtime_policy().split_front_back_planes
    {
        let _ = state
            .runtime
            .append_exchange_serialized(
                agent_id,
                crate::domain::BRAIN_OPS_SESSION_ID,
                &format!("[语音] {user_msg}"),
                reply,
                "voice_fast_mirror",
                started_at,
            )
            .await;
    }
}

/// Ultra-low-latency direct streaming path for pure conversational voice turns:
/// skips 30k-token main-session prompt assembly, tool schemas, and hidden chain-of-thought
/// (`reasoning_effort = "none"`), streaming directly into `SpeechChunker` -> 24kHz PCM TTS
/// while persisting the turn back into the agent's session asynchronously.
///
/// Returns `true` if the turn was handled (or cancelled by barge-in); returns `false` if the
/// caller should fall back transparently to full `Runtime::run_turn`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn try_run_voice_chat_fast_lane(
    state: &AppState,
    cfg: &VoiceRuntimeConfig,
    turn_id: u64,
    spoken_text: &str,
    out_tx: &mpsc::UnboundedSender<OutboundWs>,
    tts_tx: &mpsc::UnboundedSender<TtsJob>,
    active_turn_gen: &Arc<AtomicU64>,
    mut gen_rx: watch::Receiver<u64>,
) -> bool {
    let turn_started_at = Utc::now();
    let fast_lane_mode = resolve_voice_fast_lane_mode(state);
    if fast_lane_mode == VoiceFastLaneMode::Off {
        return false;
    }
    let is_greeting = is_pure_voice_greeting(spoken_text);
    if fast_lane_mode == VoiceFastLaneMode::GreetingOnly && !is_greeting {
        return false;
    }
    let Some(fast_model) = resolve_voice_fast_model(state) else {
        return false;
    };
    if voice_utterance_needs_tools(spoken_text) {
        return false;
    }

    let session_res = if cfg.session_id == MAIN_SESSION_ID {
        state
            .runtime
            .sessions()
            .load_or_create_main(&cfg.agent_id)
            .await
    } else {
        state
            .runtime
            .sessions()
            .get(&cfg.agent_id, &cfg.session_id)
            .await
    };
    let Ok(session) = session_res else {
        return false;
    };

    // Never intercept when the session has an unanswered non-voice user / background callback
    // entry at the tail (a stale aborted `[语音]` entry from barge-in should NOT poison future
    // voice fast-lane turns), or when an active DAG / Plan Mode session is in flight.
    if session.entries.last().is_some_and(|e| {
        e.role == MessageRole::User && {
            let t = e.content.trim_start();
            !t.starts_with("[语音]")
                || t.contains("<background-callback>")
                || t.contains("[后台回调]")
                || t.contains("<subagent")
        }
    }) {
        return false;
    }
    let has_active_dag = state
        .runtime
        .board()
        .list_dags(Some(&cfg.agent_id), Some(DagStatus::Active), 4)
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    let plan_state = state
        .runtime
        .board()
        .get_plan_state(&cfg.agent_id, &session.id)
        .unwrap_or_else(|_| SessionPlanState::inactive(&cfg.agent_id, &session.id));
    if has_active_dag || plan_state.phase.is_active() {
        return false;
    }

    // Only pure short greetings bypass SystemOne (0ms); all other utterances — including short
    // Chinese commands like "喂猫" / "开灯" / "不是有插件可以喂吗" — must be confirmed as pure
    // conversational chat with full recent-turn context.
    if !is_greeting
        && !confirm_voice_chat_with_systemone(
            state,
            &session,
            spoken_text,
            has_active_dag,
            plan_state.phase,
        )
        .await
    {
        return false;
    }
    if active_turn_gen.load(Ordering::SeqCst) != turn_id {
        return true;
    }

    let agent_name = state
        .runtime
        .agents()
        .get(&cfg.agent_id)
        .map(|a| a.display_name().to_owned())
        .unwrap_or_else(|_| "Astmora 智能中枢".to_owned());
    let now = Local::now();
    let weekday = match now.weekday() {
        chrono::Weekday::Mon => "星期一",
        chrono::Weekday::Tue => "星期二",
        chrono::Weekday::Wed => "星期三",
        chrono::Weekday::Thu => "星期四",
        chrono::Weekday::Fri => "星期五",
        chrono::Weekday::Sat => "星期六",
        chrono::Weekday::Sun => "星期日",
    };
    let guide_excerpt = astmora_core::runtime::guide::load_agent_guide(
        state.runtime.workspace_root(),
        &cfg.agent_id,
        false,
    )
    .map(|g| g.content.chars().take(1200).collect::<String>())
    .unwrap_or_default();
    let companion_excerpt = if cfg.agent_id == HUB_AGENT_ID {
        let raw = crate::autonomy::companion::read_companion_memory(state.runtime.workspace_root());
        raw.trim().chars().take(800).collect::<String>()
    } else {
        String::new()
    };

    let mut system_prompt = format!(
        "你是 {agent_name}（Astmora 实时语音智能中枢）。当前本地时间：{:04}-{:02}-{:02} {:02}:{:02} {weekday}。\n\
         当前正在进行实时全双工语音对话：\n\
         1. 保持你一贯的人格、称呼习惯与记忆连续性，自然口语回复，温暖、利落、有分寸，绝不端客服腔；\n\
         2. 优先简洁清晰：日常回复 1~3 句先给核心结论，方便语音实时播报；\n\
         3. 严禁使用 Markdown 标题、加粗星号、列表符号、表格或代码块；\n\
         4. 不编造未获取的实时外部数据，也绝不断言自己没有某项插件、工具或设备连接；遇到需查证、查设备或执行操作的事项，简短说明需要核实，不要凭空否定能力。",
        now.year(),
        now.month(),
        now.day(),
        now.hour(),
        now.minute()
    );
    if !guide_excerpt.trim().is_empty() {
        system_prompt.push_str("\n\n## 角色风格参考\n");
        system_prompt.push_str(guide_excerpt.trim());
    }
    if !companion_excerpt.trim().is_empty() {
        system_prompt.push_str("\n\n## 陪伴记忆摘要\n");
        system_prompt.push_str(companion_excerpt.trim());
    }

    let mut messages = Vec::with_capacity(14);
    messages.push(LlmMessage::system(system_prompt));

    // Attach up to 12 recent user/assistant turns for natural multi-turn continuity.
    let mut recent: Vec<(MessageRole, String)> = session
        .entries
        .iter()
        .rev()
        .filter(|e| {
            matches!(e.role, MessageRole::User | MessageRole::Assistant)
                && !e.content.trim().is_empty()
        })
        .take(12)
        .map(|e| {
            let text: String = e.content.trim().chars().take(400).collect();
            (e.role, text)
        })
        .collect();
    recent.reverse();
    for (role, text) in recent {
        match role {
            MessageRole::User => messages.push(LlmMessage::user(text)),
            MessageRole::Assistant => messages.push(LlmMessage::assistant(text)),
            _ => {}
        }
    }
    messages.push(LlmMessage::user(spoken_text.to_owned()));

    let req = CompletionRequest {
        model: fast_model,
        messages,
        tools: Vec::new(),
        tool_choice: None,
        max_output_tokens: Some(360),
        temperature: Some(0.65),
        reasoning_effort: resolve_voice_fast_reasoning_effort(state, is_greeting),
        agent_id: Some(cfg.agent_id.clone()),
        window_id: Some(format!("{}:voice-fast", cfg.session_id)),
    };

    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let cancel_guard_gen = active_turn_gen.clone();
    let cancel_watcher = tokio::spawn(async move {
        loop {
            if cancel_guard_gen.load(Ordering::SeqCst) != turn_id {
                let _ = cancel_tx.send(true);
                break;
            }
            if gen_rx.changed().await.is_err() {
                break;
            }
        }
    });

    let (llm_tx, mut llm_rx) = mpsc::unbounded_channel::<LlmStreamEvent>();
    let api = state.llm.api().clone();
    let llm_handle =
        tokio::spawn(async move { api.complete(req, Some(llm_tx), Some(&mut cancel_rx)).await });

    let mut chunker = SpeechChunker::new();
    let mut seq: u32 = 0;
    let mut full_reply = String::new();
    let mut queued_any_tts = false;

    while let Some(ev) = llm_rx.recv().await {
        if active_turn_gen.load(Ordering::SeqCst) != turn_id {
            break;
        }
        if let LlmStreamEvent::ContentDelta(delta) = ev {
            if delta.is_empty() {
                continue;
            }
            full_reply.push_str(&delta);
            send_json(
                out_tx,
                json!({
                    "type": "assistant_delta",
                    "text": delta,
                    "turn_id": turn_id,
                }),
            );
            if cfg.tts_enabled {
                for sentence in chunker.push_delta(&delta) {
                    let _ = tts_tx.send(TtsJob {
                        turn_id,
                        seq,
                        text: sentence,
                        voice: cfg.voice.clone(),
                        language: cfg.language.clone(),
                        instructions: cfg.instructions.clone(),
                        response_format: cfg.tts_format.clone(),
                        is_final_marker: false,
                    });
                    seq += 1;
                    queued_any_tts = true;
                }
            }
        }
    }

    let llm_res = llm_handle.await;
    cancel_watcher.abort();

    if active_turn_gen.load(Ordering::SeqCst) != turn_id {
        return true;
    }

    match llm_res {
        Ok(Ok(resp)) => {
            if full_reply.trim().is_empty() && !resp.content.trim().is_empty() {
                full_reply = resp.content.trim().to_owned();
                send_json(
                    out_tx,
                    json!({
                        "type": "assistant_delta",
                        "text": full_reply,
                        "turn_id": turn_id,
                    }),
                );
                if cfg.tts_enabled {
                    for sentence in chunker.push_delta(&full_reply) {
                        let _ = tts_tx.send(TtsJob {
                            turn_id,
                            seq,
                            text: sentence,
                            voice: cfg.voice.clone(),
                            language: cfg.language.clone(),
                            instructions: cfg.instructions.clone(),
                            response_format: cfg.tts_format.clone(),
                            is_final_marker: false,
                        });
                        seq += 1;
                        queued_any_tts = true;
                    }
                }
            }
        }
        _ => {
            // If fast-lane failed before emitting anything, seamlessly fall back to full runtime.
            if full_reply.trim().is_empty() {
                return false;
            }
        }
    }

    if full_reply.trim().is_empty() {
        return false;
    }

    if cfg.tts_enabled {
        if let Some(tail) = chunker.finish() {
            let _ = tts_tx.send(TtsJob {
                turn_id,
                seq,
                text: tail,
                voice: cfg.voice.clone(),
                language: cfg.language.clone(),
                instructions: cfg.instructions.clone(),
                response_format: cfg.tts_format.clone(),
                is_final_marker: false,
            });
            seq += 1;
            queued_any_tts = true;
        }
    }

    send_json(
        out_tx,
        json!({
            "type": "assistant_done",
            "text": full_reply,
            "turn_id": turn_id,
        }),
    );

    if cfg.tts_enabled && queued_any_tts {
        let _ = tts_tx.send(TtsJob {
            turn_id,
            seq,
            text: String::new(),
            voice: None,
            language: None,
            instructions: None,
            response_format: cfg.tts_format.clone(),
            is_final_marker: true,
        });
    } else {
        send_json(out_tx, json!({ "type": "tts_done", "turn_id": turn_id }));
        send_json(
            out_tx,
            json!({ "type": "state", "state": "idle", "turn_id": turn_id }),
        );
    }

    // Persist voice turn into session history in the background (zero latency impact).
    let state_bg = state.clone();
    let aid = cfg.agent_id.clone();
    let sid = cfg.session_id.clone();
    let user_line = spoken_text.to_owned();
    let reply_line = full_reply;
    tokio::spawn(async move {
        persist_voice_turn_to_session(
            &state_bg,
            &aid,
            &sid,
            &user_line,
            &reply_line,
            turn_started_at,
        )
        .await;
    });

    true
}

