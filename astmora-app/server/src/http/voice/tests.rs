use super::*;

#[test]
fn sanitize_markdown_strips_links_urls_and_formatting() {
    assert_eq!(
        sanitize_markdown_for_speech("### **当前进度**请看 [部署报告](https://example.com/a) 和 `status`"),
        "当前进度请看 部署报告 和 status"
    );
    assert_eq!(
        sanitize_markdown_for_speech("- 查看 https://astmora.ai/docs 详情"),
        "查看 详情"
    );
}

#[test]
fn speech_chunker_keeps_whole_sentences_intact_and_skips_code_blocks() {
    let mut chunker = SpeechChunker::new();
    let mut all = Vec::new();
    // Should NOT split mid-sentence at a comma — wait for full sentence end to prevent TTS tone drift
    all.extend(chunker.push_delta("好的，我已经帮你看完了全局状态，"));
    assert!(all.is_empty(), "must not split mid-sentence on short comma");

    all.extend(chunker.push_delta("目前一切正常。\n```rust\nfn main() {}\n```\n接下来你可以直接测试。"));
    assert_eq!(
        all,
        vec![
            "好的，我已经帮你看完了全局状态，目前一切正常。".to_owned(),
            "接下来你可以直接测试。".to_owned(),
        ]
    );

    if let Some(tail) = chunker.finish() {
        all.push(tail);
    }
    assert_eq!(all.len(), 2);
    let joined = all.join(" ");
    assert!(joined.contains("目前一切正常"));
    assert!(joined.contains("接下来你可以直接测试"));
    assert!(!joined.contains("fn main"));
}

#[test]
fn speech_chunker_provides_code_only_fallback() {
    let mut chunker = SpeechChunker::new();
    assert!(chunker.push_delta("```python\nprint('hi')\n```\n").is_empty());
    let tail = chunker.finish().expect("fallback text");
    assert!(tail.contains("屏幕"));
}

#[tokio::test]
async fn voice_session_streams_asr_to_hub_and_tts_and_supports_barge_in() {
    use std::path::PathBuf;

    use async_trait::async_trait;
    use axum::{
        body::Body,
        http::{header::CONTENT_TYPE, StatusCode},
        response::Response,
        routing::{get, post},
        Json, Router,
    };
    use tempfile::tempdir;

    use crate::{
        bus::AttentionBus,
        capability::CapabilityRegistry,
        config::{ConfigStore, UpsertConfigItem},
        devices::DeviceHub,
        domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
        llm::{
            AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink,
            LlmClient, LlmError, LlmHub, LlmStore, LlmStreamEvent,
        },
        memory::MemoryStore,
        runtime::{CompactPolicy, Runtime},
    };

    struct StreamingReplyLlm;

    #[async_trait]
    impl LlmClient for StreamingReplyLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let text = "好的，项目目前运行正常。接下来可以直接测试语音通话。";
            if let Some(tx) = events {
                let _ = tx.send(LlmStreamEvent::ContentDelta("好的，项目目前运行正常。".into()));
                let _ = tx.send(LlmStreamEvent::ContentDelta("接下来可以直接测试语音通话。".into()));
            }
            Ok(CompletionResponse {
                id: "voice-test".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: text.into(),
                ..Default::default()
            })
        }
    }

    // 1. Mock upstream ASR WS + TTS HTTP
    let mock_up = Router::new()
        .route(
            "/v1/audio/stream",
            get(|ws: WebSocketUpgrade| async move {
                ws.on_upgrade(|mut sock| async move {
                    let _ = sock
                        .send(AxumWsMsg::Text(json!({"type":"ready"}).to_string().into()))
                        .await;
                    while let Some(Ok(msg)) = sock.next().await {
                        match msg {
                            AxumWsMsg::Binary(_) => {
                                let _ = sock
                                    .send(AxumWsMsg::Text(
                                        json!({"type":"partial","text":"现在项目"})
                                            .to_string()
                                            .into(),
                                    ))
                                    .await;
                            }
                            AxumWsMsg::Text(t) if t.contains("finish") => {
                                let _ = sock
                                    .send(AxumWsMsg::Text(
                                        json!({"type":"final","text":"现在项目进度怎么样","language":"Chinese"})
                                            .to_string()
                                            .into(),
                                    ))
                                    .await;
                                break;
                            }
                            _ => {}
                        }
                    }
                })
            }),
        )
        .route(
            "/v1/audio/speech",
            post(|Json(body): Json<Value>| async move {
                let spoken = body["input"].as_str().unwrap_or("");
                Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, "audio/wav")
                    .header("x-audio-sample-rate", "24000")
                    .body(Body::from(format!("WAV:{spoken}").into_bytes()))
                    .unwrap()
            }),
        );
    let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(up_listener, mock_up).await.unwrap();
    });

    // 2. Real AppState configured with mock upstream ASR & TTS
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps =
        CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        Arc::new(StreamingReplyLlm),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir.path(),
    );
    let state = AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus: AttentionBus::in_memory().unwrap(),
        devices: DeviceHub::in_memory().unwrap(),
        shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
        config: ConfigStore::in_memory().unwrap(),
    };
    for (key, value) in [
        ("ASTMORA_ASR_ENDPOINT", format!("http://{up_addr}")),
        ("ASTMORA_TTS_ENDPOINT", format!("http://{up_addr}")),
    ] {
        state
            .config
            .upsert_item(UpsertConfigItem {
                key: key.to_owned(),
                value,
                category: Some("llm".to_owned()),
                description: None,
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .unwrap();
    }

    let app = Router::new()
        .route("/api/voice/session", get(session))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // 3. Connect as a voice client and verify full ASR -> Hub -> TTS binary loop
    let (mut ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/api/voice/session?agent_id=intelligence-hub&session_id=main&voice=Vivian"
    ))
    .await
    .unwrap();

    let first = ws.next().await.unwrap().unwrap().into_text().unwrap();
    assert!(first.contains("\"type\":\"ready\""));
    assert!(first.contains("\"asr_configured\":true"));
    assert!(first.contains("\"tts_configured\":true"));

    // Stream PCM16 frame + commit utterance
    ws.send(UpstreamWsMsg::Binary(vec![0u8; 1280].into()))
        .await
        .unwrap();
    ws.send(UpstreamWsMsg::Text(r#"{"type":"commit_utterance"}"#.into()))
        .await
        .unwrap();

    let mut saw_asr_final = false;
    let mut saw_assistant_done = false;
    let mut saw_tts_audio = false;
    let mut saw_tts_done = false;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && !saw_tts_done {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match msg {
            UpstreamWsMsg::Text(t) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                match v["type"].as_str().unwrap_or("") {
                    "asr_final" => {
                        assert_eq!(v["text"].as_str(), Some("现在项目进度怎么样"));
                        saw_asr_final = true;
                    }
                    "assistant_done" => {
                        assert!(v["text"].as_str().unwrap_or("").contains("运行正常"));
                        saw_assistant_done = true;
                    }
                    "tts_done" => {
                        saw_tts_done = true;
                    }
                    _ => {}
                }
            }
            UpstreamWsMsg::Binary(b) => {
                assert!(b.starts_with(b"WAV:"));
                saw_tts_audio = true;
            }
            _ => {}
        }
    }

    assert!(saw_asr_final, "missing asr_final");
    assert!(saw_assistant_done, "missing assistant_done");
    assert!(saw_tts_audio, "missing synthesized TTS audio frame");
    assert!(saw_tts_done, "missing tts_done");

    // 4. Verify barge_in returns interrupted state cleanly
    ws.send(UpstreamWsMsg::Text(r#"{"type":"barge_in"}"#.into()))
        .await
        .unwrap();
    let mut saw_interrupted = false;
    for _ in 0..5 {
        let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let UpstreamWsMsg::Text(t) = msg {
            if t.contains("\"state\":\"interrupted\"") {
                saw_interrupted = true;
                break;
            }
        }
    }
    assert!(saw_interrupted, "missing interrupted state after barge_in");
}

#[test]
fn proactive_opening_dedupe_matches_tts_normalized_and_truncated_variants() {
    let full = "早。深圳现在 21.7°C 阴天，体感 22.5，今天 17.4~24°C，降水概率 24%——薄外套够了，伞带不带都行，包里塞把折叠的更稳。";
    let tts_truncated = "早。深圳现在 21.7°C 阴天，体感 22.5，今天 17.4 24°C，降水概率 24%——薄外套够了，伞带";
    assert!(proactive_opening_already_recorded(full, tts_truncated));
    assert!(proactive_opening_already_recorded(
        &format!("[主动来电] {tts_truncated}"),
        tts_truncated
    ));
    assert!(!proactive_opening_already_recorded(
        full,
        "五点半了，盯了一下午屏幕吧？"
    ));
}

#[test]
fn instant_local_clock_and_tool_intent_guard_route_accurately() {
    let now_reply = try_instant_local_voice_reply("你好，现在几点了？").expect("time reply");
    assert!(now_reply.contains("现在是") && now_reply.contains("分"));
    let date_reply = try_instant_local_voice_reply("今天星期几").expect("date reply");
    assert!(date_reply.contains("今天是") && date_reply.contains("星期"));
    assert!(try_instant_local_voice_reply("现在几点下班合适").is_none());
    assert!(try_instant_local_voice_reply("今天几号发版本").is_none());

    assert!(voice_utterance_needs_tools("现在项目进度怎么样"));
    assert!(voice_utterance_needs_tools("帮我查一下明天深圳天气"));
    assert!(voice_utterance_needs_tools("打开微信发个消息"));
    assert!(voice_utterance_needs_tools("/plan 重构认证"));
    assert!(voice_utterance_needs_tools("喂猫"));
    assert!(voice_utterance_needs_tools("不是有插件可以喂吗？"));
    assert!(voice_utterance_needs_tools("喂完，你去喂。"));
    assert!(voice_utterance_needs_tools("把客厅空调关一下"));
    assert!(voice_utterance_needs_tools("批准"));
    assert!(!voice_utterance_needs_tools("今天好累啊，陪我聊两句"));
    assert!(!voice_utterance_needs_tools("给我讲个简短冷笑话"));
    assert!(!voice_utterance_needs_tools("什么是量子纠缠"));

    assert!(is_pure_voice_greeting("你好"));
    assert!(is_pure_voice_greeting("Hello。"));
    assert!(is_pure_voice_greeting("晚安呀"));
    assert!(!is_pure_voice_greeting("喂猫"));
    assert!(!is_pure_voice_greeting("好的"));
    assert!(!is_pure_voice_greeting("批准"));
    assert!(!is_pure_voice_greeting("开灯"));

    // Must keep short comma clauses unified until sentence end (no mid-sentence TTS tone drift)
    let mut chunker = SpeechChunker::new();
    assert!(chunker.push_delta("晚上好呀老板，辛苦了一天").is_empty());
    let flushed = chunker.push_delta("，今天想聊点什么呢？");
    assert_eq!(flushed, vec!["晚上好呀老板，辛苦了一天，今天想聊点什么呢？".to_owned()]);

    // Very long run-on comma clause (> 52 chars) still falls back cleanly to latest comma
    let mut long_chunker = SpeechChunker::new();
    let long_chunks = long_chunker.push_delta(
        "今天一共完成了后端并发测试、移动端界面微调、以及整个本地语音管线的音色一致性修复，目前所有指标都很稳定并且延迟保持在毫秒级"
    );
    assert_eq!(long_chunks.len(), 1);
    assert!(long_chunks[0].ends_with('，'));

    // ASR prompt-regurgitation hallucination guard must drop verbatim hotword echoes
    assert!(is_asr_prompt_hallucination(
        "打开微信,打开浏览器,打开百度,搜索,点击,往下滚,往上滚,刷新,关闭标签页,急停,继续,恢复,交还AI,闭麦,关闭唤醒,关闭主动对话,确认,取消,隔离屏,淘宝,京东,B站,知乎,抖音,小红书,网易云音乐,飞书,LibreOffice,workstation"
    ));
    assert!(is_asr_prompt_hallucination(
        "小牛,傻妞,打开微信,打开浏览器,打开百度,搜索,点击,往下滚,往上滚,刷新,关闭标签页,急停,继续,恢复,交还AI,隔离屏,淘宝,京东,B站,知乎,抖音,小红书,网易云音乐,飞书,LibreOffice,workstation。"
    ));
    assert!(is_asr_prompt_hallucination("Astmora,阿斯莫拉,莫拉,小墨,小柠"));
    assert!(!is_asr_prompt_hallucination("打开微信"));
    assert!(!is_asr_prompt_hallucination("打开浏览器帮我搜一下百度"));
    assert!(!is_asr_prompt_hallucination("淘宝和京东哪个便宜"));
}

#[test]
fn tts_self_echo_filter_drops_echoes_strips_prefixes_and_preserves_user_speech() {
    let recent = vec![
        "哈哈，中，那咱不种了。老板你忙啥呢，说给俺听听，俺也好帮你分担点。".to_owned(),
        "哈哈，俺嘴笨，老板别笑话。有啥事儿你尽管交代，俺听着呢。".to_owned(),
        "哟，这话听着怪暖的。俺也在这儿呢，老板想聊啥俺都陪着。".to_owned(),
        "嗯，俺就在这儿，随叫随到。老板要是闲着，咱就随便唠唠。".to_owned(),
        "老板，查好啦：深圳今儿个晴，十一二度，风有点儿大，体感就七度多。".to_owned(),
        "我这边没接任何喂猫的插件，喂不了。".to_owned(),
    ];

    // Exact & substring self-echoes captured from loudspeaker
    assert_eq!(
        filter_tts_self_echo("有啥事儿你？", &recent, false),
        EchoFilterResult::DropEcho
    );
    assert_eq!(
        filter_tts_self_echo("在这儿呢。", &recent, false),
        EchoFilterResult::DropEcho
    );
    assert_eq!(
        filter_tts_self_echo("十一二度。", &recent, false),
        EchoFilterResult::DropEcho
    );
    // Fuzzy ASR mishearing of own TTS ("接任何微" vs "接任何喂")
    assert_eq!(
        filter_tts_self_echo("接任何微。", &recent, true),
        EchoFilterResult::DropEcho
    );

    // Leading echoed TTS followed by real user speech -> strip only the echo prefix!
    assert_eq!(
        filter_tts_self_echo(
            "好，嗯，俺就在这儿，随叫随到。老板要是闲着，咱就随便唠唠。今天天气怎么样？我想外出。",
            &recent,
            false,
        ),
        EchoFilterResult::Keep("今天天气怎么样？我想外出。".to_owned())
    );

    // Real user speech and protected short replies must NOT be dropped
    assert_eq!(
        filter_tts_self_echo("今天天气怎么样？我想外出。", &recent, false),
        EchoFilterResult::Keep("今天天气怎么样？我想外出。".to_owned())
    );
    assert_eq!(
        filter_tts_self_echo("喂猫", &recent, false),
        EchoFilterResult::Keep("喂猫".to_owned())
    );
    assert_eq!(
        filter_tts_self_echo("好的", &recent, false),
        EchoFilterResult::Keep("好的".to_owned())
    );

    // VoiceEchoGuard PCM gating lifecycle (non-AEC desktop vs AEC client)
    let now = Instant::now();
    let mut guard = VoiceEchoGuard::new(false);
    assert!(!guard.is_pcm_gated(now));
    guard.note_tts_audio_chunk(48_000, "audio/pcm", 24_000, now); // 1000ms PCM
    assert!(guard.is_pcm_gated(now + Duration::from_millis(500)));
    assert!(guard.is_pcm_gated(now + Duration::from_millis(1200))); // inside 750ms tail
    assert!(!guard.is_pcm_gated(now + Duration::from_millis(1800))); // after playback + tail

    guard.set_client_speaking(true, now);
    assert!(guard.is_pcm_gated(now + Duration::from_secs(5)));
    guard.set_client_speaking(false, now + Duration::from_secs(5));
    assert!(guard.is_pcm_gated(now + Duration::from_secs(5) + Duration::from_millis(400)));
    assert!(!guard.is_pcm_gated(now + Duration::from_secs(5) + Duration::from_millis(800)));

    guard.set_client_speaking(true, now);
    guard.clear_playback(); // manual barge-in clears gate immediately
    assert!(!guard.is_pcm_gated(now));

    let mut aec_guard = VoiceEchoGuard::new(true);
    aec_guard.set_client_speaking(true, now);
    assert!(!aec_guard.is_pcm_gated(now));
}

#[test]
fn voice_fast_lane_mode_and_wav_encoding_behave_accurately() {
    assert_eq!(VoiceFastLaneMode::parse("greeting_only"), VoiceFastLaneMode::GreetingOnly);
    assert_eq!(VoiceFastLaneMode::parse("off"), VoiceFastLaneMode::Off);
    assert_eq!(VoiceFastLaneMode::parse("false"), VoiceFastLaneMode::Off);
    assert_eq!(VoiceFastLaneMode::parse("chat"), VoiceFastLaneMode::Chat);
    assert_eq!(VoiceFastLaneMode::parse("true"), VoiceFastLaneMode::Chat);
    assert_eq!(VoiceFastLaneMode::parse("unknown"), VoiceFastLaneMode::GreetingOnly);

    let pcm = vec![0u8; 3200];
    let wav = super::super::audio::encode_pcm16_le_to_wav(&pcm, 16_000, 1);
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(&wav[12..16], b"fmt ");
    assert_eq!(&wav[36..40], b"data");
    assert_eq!(wav.len(), 44 + 3200);
    assert_eq!(u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]), 16_000);
    assert_eq!(u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]), 3200);
}

#[tokio::test]
async fn voice_session_supports_http_openai_asr_fallback() {
    use std::path::PathBuf;

    use async_trait::async_trait;
    use axum::{
        body::Body,
        http::{header::CONTENT_TYPE, StatusCode},
        response::Response,
        routing::{get, post},
        Json, Router,
    };
    use tempfile::tempdir;

    use crate::{
        bus::AttentionBus,
        capability::CapabilityRegistry,
        config::{ConfigStore, UpsertConfigItem},
        devices::DeviceHub,
        domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
        llm::{
            AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink,
            LlmClient, LlmError, LlmHub, LlmStore, LlmStreamEvent,
        },
        memory::MemoryStore,
        runtime::{CompactPolicy, Runtime},
    };

    struct HttpFallbackReplyLlm;

    #[async_trait]
    impl LlmClient for HttpFallbackReplyLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let text = "收到，标准云端语音通道一切正常。";
            if let Some(tx) = events {
                let _ = tx.send(LlmStreamEvent::ContentDelta(text.into()));
            }
            Ok(CompletionResponse {
                id: "voice-http-test".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: text.into(),
                ..Default::default()
            })
        }
    }

    // Mock standard OpenAI-compatible HTTP-only ASR + TTS (NO WebSocket /v1/audio/stream!)
    let mock_up = Router::new()
        .route(
            "/v1/audio/transcriptions",
            post(|| async move {
                Json(json!({
                    "text": "帮我看看今天的工作安排",
                    "language": "zh",
                }))
            }),
        )
        .route(
            "/v1/audio/speech",
            post(|Json(body): Json<Value>| async move {
                let spoken = body["input"].as_str().unwrap_or("");
                Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, "audio/wav")
                    .body(Body::from(format!("WAV:{spoken}").into_bytes()))
                    .unwrap()
            }),
        );
    let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(up_listener, mock_up).await.unwrap();
    });

    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps =
        CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        Arc::new(HttpFallbackReplyLlm),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir.path(),
    );
    let state = AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus: AttentionBus::in_memory().unwrap(),
        devices: DeviceHub::in_memory().unwrap(),
        shared_db: std::sync::Arc::new(std::sync::Mutex::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        )),
        config: ConfigStore::in_memory().unwrap(),
    };
    for (key, value) in [
        ("ASTMORA_ASR_ENDPOINT", format!("http://{up_addr}/v1/audio/transcriptions")),
        ("ASTMORA_ASR_MODE", "http".to_owned()),
        ("ASTMORA_TTS_ENDPOINT", format!("http://{up_addr}/v1/audio/speech")),
        ("ASTMORA_VOICE_FAST_LANE", "off".to_owned()),
    ] {
        state
            .config
            .upsert_item(UpsertConfigItem {
                key: key.to_owned(),
                value,
                category: Some("capabilities".to_owned()),
                description: None,
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .unwrap();
    }

    let app = Router::new()
        .route("/api/voice/session", get(session))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let (mut ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/api/voice/session?agent_id=intelligence-hub&session_id=main&continuous=true"
    ))
    .await
    .unwrap();

    let first = ws.next().await.unwrap().unwrap().into_text().unwrap();
    assert!(first.contains("\"vad_mode\":\"client\""), "HTTP ASR must negotiate client VAD: {first}");
    assert!(first.contains("\"asr_transport\":\"http\""), "missing asr_transport=http: {first}");

    // Send >= 3200 bytes PCM16 + commit_utterance
    ws.send(UpstreamWsMsg::Binary(vec![1u8; 4096].into()))
        .await
        .unwrap();
    ws.send(UpstreamWsMsg::Text(r#"{"type":"commit_utterance"}"#.into()))
        .await
        .unwrap();

    let mut saw_asr_final = false;
    let mut saw_tts_audio = false;
    let mut saw_tts_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && !saw_tts_done {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match msg {
            UpstreamWsMsg::Text(t) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                match v["type"].as_str().unwrap_or("") {
                    "asr_final" => {
                        assert_eq!(v["text"].as_str(), Some("帮我看看今天的工作安排"));
                        saw_asr_final = true;
                    }
                    "tts_done" => saw_tts_done = true,
                    _ => {}
                }
            }
            UpstreamWsMsg::Binary(b) => {
                assert!(b.starts_with(b"WAV:"));
                saw_tts_audio = true;
            }
            _ => {}
        }
    }
    assert!(saw_asr_final, "missing HTTP asr_final");
    assert!(saw_tts_audio, "missing synthesized TTS audio frame");
    assert!(saw_tts_done, "missing tts_done");
}

#[test]
fn classifies_voice_emergency_stop_and_confirm_utterances_safely() {
    assert_eq!(
        classify_voice_emergency_stop("急停"),
        Some(VoiceEmergencyStopScope::ActiveTarget)
    );
    assert_eq!(
        classify_voice_emergency_stop("停下！"),
        Some(VoiceEmergencyStopScope::ActiveTarget)
    );
    assert_eq!(
        classify_voice_emergency_stop("全部急停"),
        Some(VoiceEmergencyStopScope::All)
    );
    assert_eq!(
        classify_voice_emergency_stop("所有设备停止。"),
        Some(VoiceEmergencyStopScope::All)
    );
    assert_eq!(classify_voice_emergency_stop("继续"), None);

    // Explicit action confirmation phrases only; casual "好/嗯" must never approve high-risk actions.
    assert_eq!(classify_voice_confirm_utterance("确认执行！"), Some(true));
    assert_eq!(classify_voice_confirm_utterance("批准执行"), Some(true));
    assert_eq!(classify_voice_confirm_utterance("取消"), Some(false));
    assert_eq!(classify_voice_confirm_utterance("不要执行。"), Some(false));
    assert_eq!(classify_voice_confirm_utterance("好的"), None);
    assert_eq!(classify_voice_confirm_utterance("嗯嗯"), None);
}

#[tokio::test]
async fn voice_session_tracks_origin_sticky_target_multi_device_route_and_confirm_relay() {
    use std::path::PathBuf;
    use async_trait::async_trait;
    use axum::{routing::get, Router};
    use tempfile::tempdir;

    use crate::{
        bus::AttentionBus,
        capability::CapabilityRegistry,
        config::ConfigStore,
        devices::DeviceHub,
        domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
        llm::{
            AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink,
            LlmClient, LlmError, LlmHub, LlmStore, LlmStreamEvent,
        },
        memory::MemoryStore,
        runtime::{CompactPolicy, Runtime},
    };

    let captured_prompts = Arc::new(StdMutex::new(Vec::<String>::new()));

    struct CapturingHubLlm {
        prompts: Arc<StdMutex<Vec<String>>>,
    }

    #[async_trait]
    impl LlmClient for CapturingHubLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            if let Some(last_user) = req
                .messages
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::User)
            {
                self.prompts.lock().unwrap().push(last_user.content.clone());
            }
            let text = "收到，正在协调手机和电脑把网页传过去。";
            if let Some(tx) = events {
                let _ = tx.send(LlmStreamEvent::ContentDelta(text.into()));
            }
            Ok(CompletionResponse {
                id: "collab-test".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: text.into(),
                ..Default::default()
            })
        }
    }

    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps =
        CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        Arc::new(CapturingHubLlm {
            prompts: captured_prompts.clone(),
        }),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir.path(),
    );
    let state = AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus: AttentionBus::in_memory().unwrap(),
        devices: DeviceHub::in_memory().unwrap(),
        shared_db: Arc::new(StdMutex::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        )),
        config: ConfigStore::in_memory().unwrap(),
    };

    let app = Router::new()
        .route("/api/voice/session", get(session))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let (mut ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/api/voice/session?agent_id=intelligence-hub&session_id=main&origin_device_id=android-phone-1&origin_device_name=Xiaomi12S&origin_platform=android"
    ))
    .await
    .unwrap();

    // 1. Handshake reflects speaking device identity and initial target defaulting to origin.
    let first: Value = serde_json::from_str(
        ws.next().await.unwrap().unwrap().into_text().unwrap().as_str(),
    )
    .unwrap();
    assert_eq!(first["type"], "ready");
    assert_eq!(first["origin_device_id"], "android-phone-1");
    assert_eq!(first["origin_device_name"], "Xiaomi12S");
    assert_eq!(first["active_target_device_id"], "android-phone-1");

    // 2. Switching sticky target device broadcasts `target_device_changed`.
    ws.send(UpstreamWsMsg::Text(
        json!({
            "type": "set_target_device",
            "device_id": "workstation-01",
            "device_name": "workstation"
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let mut saw_switched = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !saw_switched {
        let txt = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v["type"] == "target_device_changed" {
            assert_eq!(v["device_id"], "workstation-01");
            assert_eq!(v["device_name"], "workstation");
            assert_eq!(v["origin_device_id"], "android-phone-1");
            assert_eq!(v["switched"], true);
            saw_switched = true;
        }
    }
    assert!(saw_switched, "expected target_device_changed");

    // 3. Cross-device Confirm Pill raised on `workstation-01` mirrors to the phone voice WS
    //    and can be resolved directly from the voice WS (`resolve_confirm`).
    let confirm_id = format!("cfm-voice-collab-{}", Utc::now().timestamp_nanos_opt().unwrap_or(1));
    let confirm_req = ConfirmRequest {
        confirm_id: confirm_id.clone(),
        device_id: "workstation-01".to_owned(),
        display_id: 0,
        category: "destructive_hotkey".to_owned(),
        summary: "关闭 workstation 当前窗口".to_owned(),
        command: "key alt+f4".to_owned(),
        timeout_secs: 15,
        expires_at_ms: Utc::now().timestamp_millis() + 15_000,
        x: None,
        y: None,
    };
    let confirm_wait = tokio::spawn(async move {
        LiveConfirmBroker::global()
            .request_confirmation(confirm_req)
            .await
    });

    let mut saw_confirm_req = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !saw_confirm_req {
        let txt = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v["type"] == "confirm_requested"
            && v["confirm"]["confirm_id"].as_str() == Some(confirm_id.as_str())
        {
            assert_eq!(v["confirm"]["device_id"], "workstation-01");
            saw_confirm_req = true;
        }
    }
    assert!(saw_confirm_req, "expected mirrored confirm_requested on voice WS");

    ws.send(UpstreamWsMsg::Text(
        json!({
            "type": "resolve_confirm",
            "confirm_id": confirm_id,
            "allow": true,
            "reason": "手机语音端点击确认"
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();

    let approved = tokio::time::timeout(Duration::from_secs(5), confirm_wait)
        .await
        .unwrap()
        .unwrap();
    assert!(approved, "expected LiveConfirmBroker to resolve approved=true");

    // 4. Multi-device transfer utterance bypasses single-device live_smart and reaches Hub
    //    with `[语音跨设备协同上下文]` carrying both origin and sticky target!
    ws.send(UpstreamWsMsg::Text(
        json!({
            "type": "text_input",
            "text": "把电脑当前这个网页发到我手机上接着看"
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();

    let mut saw_assistant_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && !saw_assistant_done {
        let txt = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v["type"] == "assistant_done" {
            saw_assistant_done = true;
        }
    }
    assert!(saw_assistant_done, "expected hub assistant_done for multi-device utterance");

    let prompts = captured_prompts.lock().unwrap().clone();
    assert!(
        prompts.iter().any(|p| p.contains("[语音跨设备协同上下文]")
            && p.contains("android-phone-1")
            && p.contains("workstation-01")),
        "expected Hub prompt to carry cross-device voice context, got: {prompts:?}"
    );
}
