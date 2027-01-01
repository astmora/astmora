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

pub(crate) fn friendly_tool_label(tool_name: &str) -> &'static str {
    match tool_name {
        "live_control" => "正在操控隔离屏",
        "device_control" => "正在跨设备操控",
        "mesh_agent" => "正在协同远端智能体",
        "browser_control" => "正在操作浏览器",
        "hub_overview" => "正在盘点全局态势",
        "hub_briefing" => "正在获取全局简报",
        "dispatch_work" => "正在派发并行任务",
        "decision_resolve" => "正在提交决策处理",
        "directive_report" => "正在向主脑汇报结果",
        "hub_orchestrate" => "正在委派专家处理",
        "hub_queue" => "正在调度任务队列",
        "hub_companion" => "正在查阅陪伴记忆与天气",
        "hub_evolve" => "正在检视系统自进化",
        "hub_manage_experts" | "agent_foundry" => "正在调度专家团队",
        "hub_manage_plugins" | "capability_registry" => "正在检索插件与能力",
        "hub_strategic_mind" => "正在查阅战略规划",
        "hub_manage_schedules" | "schedule" => "正在处理日程提醒",
        "web_search" => "正在联网搜索",
        "web_fetch" => "正在读取网页内容",
        "kb_search" | "memory_recall" | "experience_recall" => "正在检索记忆与资料库",
        "memory_write" => "正在写入记忆",
        "bash" | "read" | "glob" | "grep" => "正在查询工作区信息",
        _ => "正在调用工具处理",
    }
}

/// Streaming Markdown-aware text cleaner and low-latency sentence chunker for TTS.
#[derive(Debug, Default)]
pub(crate) struct SpeechChunker {
    raw_line: String,
    clean_buf: String,
    in_code_block: bool,
    had_code_block: bool,
    emitted_count: usize,
}

impl SpeechChunker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn push_delta(&mut self, delta: &str) -> Vec<String> {
        let mut ready = Vec::new();
        for ch in delta.chars() {
            if ch == '\n' {
                let line = std::mem::take(&mut self.raw_line);
                self.ingest_completed_line(&line, &mut ready);
            } else {
                self.raw_line.push(ch);
            }
        }
        // Flush intra-line sentences when a prosody-safe boundary is reached (skip while inside
        // code fence or while typing the opening ``` fence or a markdown table).
        while !self.in_code_block
            && !self.raw_line.trim_start().starts_with("```")
            && !self.raw_line.trim_start().starts_with('|')
        {
            let Some(split_byte) =
                find_inline_flush_boundary(&self.raw_line, self.emitted_count == 0)
            else {
                break;
            };
            let head = self.raw_line[..split_byte].to_owned();
            let tail = self.raw_line[split_byte..].to_owned();
            self.raw_line = tail;
            self.append_cleaned_fragment(&head);
            self.drain_ready_sentences(&mut ready, true);
        }
        ready
    }

    pub(crate) fn finish(mut self) -> Option<String> {
        let mut ready = Vec::new();
        if !self.raw_line.is_empty() {
            let line = std::mem::take(&mut self.raw_line);
            self.ingest_completed_line(&line, &mut ready);
        }
        self.drain_ready_sentences(&mut ready, true);
        let combined = ready.join(" ");
        let trimmed = combined.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
        if self.emitted_count == 0 && self.had_code_block {
            return Some("相关代码和详细内容已经显示在屏幕上。".to_owned());
        }
        None
    }

    pub(super) fn ingest_completed_line(&mut self, line: &str, ready: &mut Vec<String>) {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            self.in_code_block = !self.in_code_block;
            self.had_code_block = true;
            self.drain_ready_sentences(ready, true);
            return;
        }
        if self.in_code_block {
            return;
        }
        // Skip Markdown horizontal rules and table separator rows
        if is_markdown_rule_or_table_sep(trimmed) || trimmed.starts_with('|') {
            return;
        }
        self.append_cleaned_fragment(trimmed);
        if !self.clean_buf.is_empty() && !ends_with_strong_punct(&self.clean_buf) {
            self.clean_buf.push('。');
        }
        self.drain_ready_sentences(ready, false);
    }

    pub(super) fn append_cleaned_fragment(&mut self, raw: &str) {
        let cleaned = sanitize_markdown_for_speech(raw);
        if cleaned.is_empty() {
            return;
        }
        if !self.clean_buf.is_empty() {
            let last = self.clean_buf.chars().last().unwrap_or(' ');
            let first = cleaned.chars().next().unwrap_or(' ');
            if last.is_ascii_alphanumeric() && first.is_ascii_alphanumeric() {
                self.clean_buf.push(' ');
            }
        }
        self.clean_buf.push_str(&cleaned);
    }

    pub(super) fn drain_ready_sentences(&mut self, out: &mut Vec<String>, force: bool) {
        loop {
            let first_chunk = self.emitted_count == 0;
            let split_at = if force {
                if self.clean_buf.trim().is_empty() {
                    None
                } else {
                    Some(self.clean_buf.len())
                }
            } else {
                find_chunk_split(&self.clean_buf, first_chunk)
            };
            let Some(idx) = split_at else {
                break;
            };
            let piece = self.clean_buf[..idx].trim().to_owned();
            self.clean_buf = self.clean_buf[idx..].trim_start().to_owned();
            if has_speakable_content(&piece) {
                self.emitted_count += 1;
                out.push(piece);
            }
            if force && self.clean_buf.is_empty() {
                break;
            }
        }
    }
}

pub(super) fn is_strong_punct(ch: char) -> bool {
    matches!(ch, '。' | '！' | '？' | '!' | '?' | '；' | ';')
}

pub(super) fn is_soft_punct(ch: char) -> bool {
    matches!(ch, '，' | '、' | ',' | '：' | ':')
}

pub(super) fn ends_with_strong_punct(s: &str) -> bool {
    s.trim_end()
        .chars()
        .last()
        .is_some_and(|c| is_strong_punct(c) || c == '.')
}

pub(super) fn has_speakable_content(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(&c))
}

pub(super) fn is_markdown_rule_or_table_sep(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return true;
    }
    trimmed
        .chars()
        .all(|c| matches!(c, '-' | '_' | '*' | '|' | ':' | ' '))
}

pub(super) fn find_inline_flush_boundary(raw_line: &str, is_first: bool) -> Option<usize> {
    // Avoid splitting inside open markdown links `[text](url)` or inline code `` `foo` ``
    if raw_line.matches('`').count() % 2 != 0 {
        return None;
    }
    if raw_line.matches('[').count() != raw_line.matches(']').count() {
        return None;
    }
    if raw_line.contains("](") && raw_line.matches('(').count() != raw_line.matches(')').count() {
        return None;
    }
    find_chunk_split(raw_line, is_first)
}

/// Finds a prosody-preserving split boundary for streaming TTS.
///
/// Autoregressive local TTS models (e.g. `qwen3-tts-1.7b`) sample fresh prosody on each
/// independent HTTP request; splitting at short 7-char commas causes audible mid-sentence
/// tone shifts. Instead we prefer complete sentence boundaries (`。！？!?；;`), and only
/// fall back to soft commas when a single run-on clause grows long (>= 52/64 chars).
pub(super) fn find_chunk_split(text: &str, is_first: bool) -> Option<usize> {
    let min_strong = if is_first { 8 } else { 10 };
    let min_soft = 24usize;
    let soft_trigger = if is_first { 52 } else { 64 };
    let hard_cap = if is_first { 88 } else { 110 };

    let mut char_count = 0usize;
    let mut last_soft: Option<usize> = None;
    let mut cap_byte: Option<usize> = None;

    for (idx, ch) in text.char_indices() {
        char_count += 1;
        let end = idx + ch.len_utf8();
        if is_strong_punct(ch) && char_count >= min_strong {
            return Some(end);
        }
        // Treat ASCII period as sentence end only when followed by whitespace or end-of-string (avoid 1.5 / file.rs)
        if ch == '.' && char_count >= min_strong {
            let next_ch = text[end..].chars().next();
            if next_ch.is_none_or(|c| c.is_whitespace()) {
                return Some(end);
            }
        }
        if is_soft_punct(ch) && char_count >= min_soft {
            last_soft = Some(end);
        }
        if char_count >= hard_cap && cap_byte.is_none() {
            cap_byte = Some(end);
            break;
        }
    }

    if char_count >= soft_trigger {
        if let Some(soft_end) = last_soft {
            return Some(soft_end);
        }
    }
    cap_byte
}

pub(crate) fn sanitize_markdown_for_speech(input: &str) -> String {
    let mut s = input.trim().to_owned();
    if s.is_empty() {
        return String::new();
    }

    // Strip leading heading markers (#, ##, ...) and blockquote (> )
    while let Some(rest) = s
        .strip_prefix('#')
        .or_else(|| s.strip_prefix('>'))
    {
        s = rest.trim_start().to_owned();
    }
    // Strip leading unordered list bullet (`- `, `* `, `• `)
    if let Some(rest) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("• "))
    {
        s = rest.trim_start().to_owned();
    }

    // Convert Markdown links `[label](url)` -> `label` (and drop images `![alt](url)` -> `alt`)
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '!' && i + 1 < chars.len() && chars[i + 1] == '[' {
            i += 1;
            continue;
        }
        if chars[i] == '[' {
            if let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']') {
                let close_idx = i + 1 + close_bracket;
                if close_idx + 1 < chars.len() && chars[close_idx + 1] == '(' {
                    if let Some(close_paren) = chars[close_idx + 2..].iter().position(|&c| c == ')')
                    {
                        for &c in &chars[i + 1..close_idx] {
                            out.push(c);
                        }
                        i = close_idx + 2 + close_paren + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    // Strip bare http(s):// URLs and file:// URLs so TTS never reads URLs letter-by-letter
    let mut no_urls = String::with_capacity(out.len());
    for token in out.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("file://")
        {
            continue;
        }
        if !no_urls.is_empty() {
            no_urls.push(' ');
        }
        no_urls.push_str(token);
    }

    // Remove Markdown emphasis/code decorators
    let cleaned: String = no_urls
        .chars()
        .filter(|c| !matches!(c, '`' | '*' | '~'))
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

