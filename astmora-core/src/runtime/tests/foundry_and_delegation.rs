#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn derived_agent_collab_send_enforces_star_routing_direct_links_and_static_peers() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    let mut pa = crate::domain::AgentConfig::default_hub();
    pa.id = "personal-assistant".into();
    pa.name = "私人助理".into();
    pa.is_hub = false;
    pa.plugins = vec!["life-device".into()];
    agents.create(pa).unwrap();

    let mut mijia = crate::domain::AgentConfig::default_hub();
    mijia.id = "mijia-lead".into();
    mijia.name = "米家项目负责人".into();
    mijia.is_hub = false;
    mijia.owned_projects = vec!["projects/mijia".into()];
    agents.create(mijia).unwrap();

    // Static allowlist configured ONLY on `schedule-keeper` to verify symmetric peer authorization.
    let mut keeper = crate::domain::AgentConfig::default_hub();
    keeper.id = "schedule-keeper".into();
    keeper.name = "日程管家".into();
    keeper.is_hub = false;
    keeper.collab_peers = vec!["personal-assistant".into()];
    agents.create(keeper).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    struct CollabScenarioMockLlm {
        pa_step: Mutex<usize>,
        hub_bg_tools: Arc<Mutex<Vec<String>>>,
        mijia_prompts: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl LlmClient for CollabScenarioMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            let last_msg = req.messages.last().unwrap();

            if aid == "schedule-keeper" {
                return Ok(CompletionResponse {
                    id: "keeper-ok".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已记录今晚 22:00 睡眠模式日程。".into(),
                    ..Default::default()
                });
            }

            if aid == "mijia-lead" {
                self.mijia_prompts
                    .lock()
                    .unwrap()
                    .push(last_msg.content.clone());
                if last_msg.content.contains("2700K") {
                    return Ok(CompletionResponse {
                        id: "mijia-direct".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "直连指令已执行：卧室主灯已切到 2700K 暖光、亮度 30%。".into(),
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "mijia-check".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "卧室主灯在线，当前色温 4500K，可切换至 2700K。".into(),
                    ..Default::default()
                });
            }

            if aid == HUB_AGENT_ID {
                *self.hub_bg_tools.lock().unwrap() =
                    req.tools.iter().map(|t| t.name.clone()).collect();
                if last_msg.role == MessageRole::Tool {
                    return Ok(CompletionResponse {
                        id: "hub-reply".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "已向 mijia-lead 核对（卧室灯在线 4500K），并为你开通任务临时直连 task-night-lamp，可直接联系 mijia-lead 执行调灯。".into(),
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "hub-act".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "h-link".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "open_direct_link",
                                "agent_a": "personal-assistant",
                                "agent_b": "mijia-lead",
                                "task_id": "task-night-lamp",
                                "reason": "米家调灯多轮协同",
                                "ttl_minutes": 30
                            }),
                        },
                        ToolCall {
                            id: "h-del".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "delegate",
                                "target_agent_id": "mijia-lead",
                                "task": "核对卧室主灯状态",
                                "session_mode": "isolated"
                            }),
                        },
                    ],
                    ..Default::default()
                });
            }

            // personal-assistant rounds
            let step = {
                let mut g = self.pa_step.lock().unwrap();
                let cur = *g;
                *g += 1;
                cur
            };
            match step {
                0 => Ok(CompletionResponse {
                    id: "pa-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "pa-peers-1".into(),
                            name: "collab_send".into(),
                            arguments: json!({ "action": "list_peers" }),
                        },
                        ToolCall {
                            id: "pa-unauth".into(),
                            name: "collab_send".into(),
                            arguments: json!({
                                "to": "mijia-lead",
                                "message": "未经授权尝试直连调灯"
                            }),
                        },
                    ],
                    ..Default::default()
                }),
                1 => {
                    // Verify unauthorized direct send failed and list_peers saw hub + static peer only.
                    let peers_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-peers-1"))
                        .unwrap();
                    assert!(peers_res.content.contains("star_to_hub"));
                    assert!(peers_res.content.contains("schedule-keeper"));
                    assert!(peers_res.content.contains("static_peer"));
                    assert!(!peers_res.content.contains("mijia-lead"));

                    let unauth_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-unauth"))
                        .unwrap();
                    assert!(unauth_res.content.contains("\"ok\":false"));
                    assert!(unauth_res.content.contains("not authorized"));

                    // Escalate to intelligence-hub AND message static peer schedule-keeper!
                    Ok(CompletionResponse {
                        id: "pa-1".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "pa-esc".into(),
                                name: "collab_send".into(),
                                arguments: json!({
                                    "to": "intelligence-hub",
                                    "message": "用户要调低卧室米家灯色温，请协同 mijia-lead 并开通直连"
                                }),
                            },
                            ToolCall {
                                id: "pa-static".into(),
                                name: "collab_send".into(),
                                arguments: json!({
                                    "to": "schedule-keeper",
                                    "message": "记录今晚 22:00 睡眠模式"
                                }),
                            },
                        ],
                        ..Default::default()
                    })
                }
                2 => {
                    let esc_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-esc"))
                        .unwrap();
                    assert!(esc_res.content.contains("\"route\":\"star_to_hub\""));
                    assert!(esc_res.content.contains("task-night-lamp"));

                    let static_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-static"))
                        .unwrap();
                    assert!(static_res.content.contains("\"route\":\"static_peer\""));
                    assert!(static_res.content.contains("22:00"));

                    // Now list_peers should include mijia-lead via direct_link, and direct send must succeed!
                    Ok(CompletionResponse {
                        id: "pa-2".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "pa-peers-2".into(),
                                name: "collab_send".into(),
                                arguments: json!({ "action": "list_peers" }),
                            },
                            ToolCall {
                                id: "pa-direct".into(),
                                name: "collab_send".into(),
                                arguments: json!({
                                    "to": "mijia-lead",
                                    "message": "请将卧室主灯切换至 2700K 暖光"
                                }),
                            },
                        ],
                        ..Default::default()
                    })
                }
                3 => {
                    let peers2 = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-peers-2"))
                        .unwrap();
                    assert!(peers2.content.contains("mijia-lead"));
                    assert!(peers2.content.contains("direct_link"));
                    assert!(peers2.content.contains("task-night-lamp"));

                    let direct_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("pa-direct"))
                        .unwrap();
                    assert!(direct_res.content.contains("\"ok\":true"));
                    assert!(direct_res.content.contains("\"route\":\"direct_link\""));
                    assert!(direct_res.content.contains("2700K 暖光"));

                    Ok(CompletionResponse {
                        id: "pa-final".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "已通过中枢协调并直连米家负责人完成调灯（2700K 暖光），同时已同步 22:00 睡眠日程。".into(),
                        ..Default::default()
                    })
                }
                _ => {
                    // Turn 2 after direct link is closed: direct send to mijia-lead MUST fail again!
                    if last_msg.role == MessageRole::Tool {
                        assert!(last_msg.content.contains("\"ok\":false"));
                        assert!(last_msg.content.contains("not authorized"));
                        return Ok(CompletionResponse {
                            id: "pa-closed-done".into(),
                            model: req.model,
                            provider_id: "mock".into(),
                            content: "直连已关闭，无法再直接发消息给 mijia-lead。".into(),
                            ..Default::default()
                        });
                    }
                    Ok(CompletionResponse {
                        id: "pa-after-close".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "pa-closed-try".into(),
                            name: "collab_send".into(),
                            arguments: json!({
                                "to": "mijia-lead",
                                "message": "关闭后再次尝试直连"
                            }),
                        }],
                        ..Default::default()
                    })
                }
            }
        }
    }

    let hub_bg_tools = Arc::new(Mutex::new(Vec::new()));
    let mijia_prompts = Arc::new(Mutex::new(Vec::new()));
    let runtime = Runtime::with_custom_client(
        Arc::new(CollabScenarioMockLlm {
            pa_step: Mutex::new(0),
            hub_bg_tools: hub_bg_tools.clone(),
            mijia_prompts: mijia_prompts.clone(),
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
        &workspace,
    );
    let mut bus_rx = runtime.subscribe_events();

    // Verify tool visibility split across Lean (default) and Full surfaces:
    // derived agent keeps Lean core + `activate_tools` by default and exposes `collab_send` in Full mode;
    // hub exposes `hub_orchestrate` and never `collab_send`.
    let pa_lean = runtime
        .inspect_session_context("personal-assistant", MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(pa_lean.tools.iter().any(|t| t.name == "activate_tools"));
    assert!(!pa_lean.tools.iter().any(|t| t.name == "hub_orchestrate"));
    assert!(pa_lean.system_prompt.contains("collab_send"));

    runtime.set_tool_surface(crate::runtime::ToolSurfaceMode::Full);
    let pa_ctx = runtime
        .inspect_session_context("personal-assistant", MAIN_SESSION_ID)
        .await
        .unwrap();
    let pa_tools: Vec<&str> = pa_ctx.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(pa_tools.contains(&"collab_send"));
    assert!(!pa_tools.contains(&"hub_orchestrate"));
    runtime.set_tool_surface(crate::runtime::ToolSurfaceMode::Lean);

    let hub_ctx = runtime
        .inspect_session_context(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    let hub_tools: Vec<&str> = hub_ctx.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(!hub_tools.contains(&"collab_send"));
    assert!(hub_tools.contains(&"hub_orchestrate"));

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "personal-assistant".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我把卧室米家灯调暖并记 22:00 睡眠模式".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out.content.contains("2700K 暖光"));

    // Hub running in isolated Background session from escalation must have forge + fork + orchestrate!
    {
        let bg_tools = hub_bg_tools.lock().unwrap();
        assert!(bg_tools.contains(&"hub_orchestrate".to_owned()));
        assert!(bg_tools.contains(&"capability_forge".to_owned()));
        assert!(bg_tools.contains(&"session_open".to_owned()));
    }

    // Mijia received first a hub delegation, then a direct_link message from personal-assistant!
    {
        let mp = mijia_prompts.lock().unwrap();
        assert_eq!(mp.len(), 2);
        assert!(mp[0].contains("[Delegated by intelligence-hub"));
        assert!(mp[1].contains("[Collab message from `personal-assistant` · route=direct_link"));
    }

    // Verify CollabMessage & CollabReply broadcast events were emitted.
    let mut saw_collab_msg = false;
    let mut saw_collab_reply = false;
    while let Ok(ev) = bus_rx.try_recv() {
        match ev.event {
            RuntimeEvent::CollabMessage { route, .. } if route == "direct_link" => {
                saw_collab_msg = true;
            }
            RuntimeEvent::CollabReply { ok: true, .. } => {
                saw_collab_reply = true;
            }
            _ => {}
        }
    }
    assert!(saw_collab_msg, "expected CollabMessage(direct_link) on bus");
    assert!(saw_collab_reply, "expected CollabReply(ok=true) on bus");

    // Close the task direct link and verify direct send is revoked immediately.
    runtime
        .collab()
        .close_link(None, Some("task-night-lamp"))
        .unwrap();
    let out2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "personal-assistant".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "再发一次直连".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out2.content.contains("直连已关闭"));
}

#[tokio::test]
async fn collab_prevents_sync_cycles_enforces_hop_limit_and_delivers_async_callbacks() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    // Create 5 chained peers n0 <-> n1 <-> n2 <-> n3 <-> n4 for cycle + hop-limit + async callback tests.
    for i in 0..5 {
        let mut a = crate::domain::AgentConfig::default_hub();
        a.id = format!("n{i}");
        a.name = format!("节点 {i}");
        a.is_hub = false;
        if i + 1 < 5 {
            a.collab_peers = vec![format!("n{}", i + 1)];
        }
        agents.create(a).unwrap();
    }

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let async_callback_done = Arc::new(Notify::new());
    let observed_callback = Arc::new(Mutex::new(String::new()));

    struct GuardMockLlm {
        async_callback_done: Arc<Notify>,
        observed_callback: Arc<Mutex<String>>,
    }

    #[async_trait]
    impl LlmClient for GuardMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            let last = req.messages.last().unwrap();

            // Scenario A: n0 -> intelligence-hub -> tries sync delegate back to n0 (CYCLE GUARD!)
            if aid == HUB_AGENT_ID {
                if last.role == MessageRole::Tool {
                    assert!(
                        last.content.contains("sync cycle detected"),
                        "hub sync cycle should be blocked, got: {}",
                        last.content
                    );
                    return Ok(CompletionResponse {
                        id: "hub-cycle-handled".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "HUB_CYCLE_GUARD_TRIGGERED".into(),
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "hub-try-cycle".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "hc1".into(),
                        name: "hub_orchestrate".into(),
                        arguments: json!({
                            "action": "delegate",
                            "target_agent_id": "n0",
                            "task": "回拨 n0 测试死锁拦截",
                            "session_mode": "main"
                        }),
                    }],
                    ..Default::default()
                });
            }

            if aid == "n0" {
                if last.content.contains("TEST_CYCLE") {
                    return Ok(CompletionResponse {
                        id: "n0-cycle".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "c-hub".into(),
                            name: "collab_send".into(),
                            arguments: json!({
                                "to": "intelligence-hub",
                                "message": "触发环路检测"
                            }),
                        }],
                        ..Default::default()
                    });
                }
                if last.content.contains("TEST_HOPS") {
                    return Ok(CompletionResponse {
                        id: "n0-hops".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "h-0".into(),
                            name: "collab_send".into(),
                            arguments: json!({ "to": "n1", "message": "HOP_CHAIN" }),
                        }],
                        ..Default::default()
                    });
                }
                if last.content.contains("TEST_ASYNC") {
                    return Ok(CompletionResponse {
                        id: "n0-async".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "a-0".into(),
                            name: "collab_send".into(),
                            arguments: json!({
                                "to": "n1",
                                "message": "ASYNC_WORK",
                                "background": true
                            }),
                        }],
                        ..Default::default()
                    });
                }
                if last.content.contains("[Delegation Completed]")
                    && last.content.contains("from `n1`")
                {
                    *self.observed_callback.lock().unwrap() = last.content.clone();
                    self.async_callback_done.notify_one();
                    return Ok(CompletionResponse {
                        id: "n0-cb-done".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "收到 n1 异步协作回流。".into(),
                        ..Default::default()
                    });
                }
                if last.role == MessageRole::Tool {
                    return Ok(CompletionResponse {
                        id: "n0-tool-reply".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: format!("N0_OBSERVED: {}", last.content),
                        ..Default::default()
                    });
                }
            }

            // Async work on n1
            if aid == "n1" && last.content.contains("ASYNC_WORK") {
                tokio::time::sleep(Duration::from_millis(40)).await;
                return Ok(CompletionResponse {
                    id: "n1-async-reply".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "ASYNC_DELIVERABLE_FROM_N1".into(),
                    ..Default::default()
                });
            }

            // Hop chain n1 -> n2 -> n3 -> tries n4 (exceeds MAX_COLLAB_HOPS=3) AND n1 tries cycle back to n0!
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: format!("{aid}-reply"),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("{aid}_SAW: {}", last.content),
                    ..Default::default()
                });
            }
            let next_hop = match aid.as_str() {
                "n1" => Some(("n2", "n0")), // tries forwarding to n2 (ok) AND cycling back to n0 (blocked!)
                "n2" => Some(("n3", "")),
                "n3" => Some(("n4", "")), // hop 3 >= MAX_COLLAB_HOPS -> blocked!
                _ => None,
            };
            if let Some((fwd, cycle_target)) = next_hop {
                let mut calls = Vec::new();
                if !cycle_target.is_empty() {
                    calls.push(ToolCall {
                        id: format!("cyc-{aid}"),
                        name: "collab_send".into(),
                        arguments: json!({ "to": cycle_target, "message": "BACK_TO_CALLER" }),
                    });
                }
                calls.push(ToolCall {
                    id: format!("fwd-{aid}"),
                    name: "collab_send".into(),
                    arguments: json!({ "to": fwd, "message": "HOP_CHAIN" }),
                });
                return Ok(CompletionResponse {
                    id: format!("{aid}-fwd"),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: calls,
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "default".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(GuardMockLlm {
            async_callback_done: async_callback_done.clone(),
            observed_callback: observed_callback.clone(),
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
        &workspace,
    );

    // 1. Hub sync cycle guard (n0 -> intelligence-hub -> n0) MUST NOT deadlock!
    let cycle_out = tokio::time::timeout(
        Duration::from_secs(3),
        runtime.run_turn(
            TurnRequest {
                agent_id: "n0".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "TEST_CYCLE".into(),
                images: vec![],
                model_override: None,
            },
            None,
        ),
    )
    .await
    .expect("hub sync cycle guard must return without deadlocking")
    .unwrap();
    assert!(
        cycle_out.content.contains("HUB_CYCLE_GUARD_TRIGGERED"),
        "got: {}",
        cycle_out.content
    );

    // 2. Peer sync cycle guard (n1 -> n0) + MAX_COLLAB_HOPS=3 storm guard (n3 -> n4)
    let hop_out = tokio::time::timeout(
        Duration::from_secs(3),
        runtime.run_turn(
            TurnRequest {
                agent_id: "n0".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "TEST_HOPS".into(),
                images: vec![],
                model_override: None,
            },
            None,
        ),
    )
    .await
    .expect("peer cycle + hop limit must complete promptly")
    .unwrap();
    assert!(
        hop_out.content.contains("hop limit reached"),
        "expected MAX_COLLAB_HOPS guard at n3->n4, got: {}",
        hop_out.content
    );
    // Also verify n1's cycle attempt back to n0 was rejected cleanly in archive!
    let n1_hist = runtime
        .archive()
        .list_session_history("n1", None, 20, None)
        .unwrap();
    let cyc_tool = n1_hist
        .iter()
        .find(|r| r.tool_call_id.as_deref() == Some("cyc-n1"))
        .expect("cyc-n1 recorded");
    assert!(
        cyc_tool.content.contains("sync cycle detected"),
        "expected peer sync cycle guard at n1->n0, got: {}",
        cyc_tool.content
    );

    // 3. Async background collab_send returns immediately and delivers coalesced callback to n0 main!
    let async_out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "n0".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "TEST_ASYNC".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(async_out.content.contains("\"status\":\"running\""));
    assert!(async_out.content.contains("\"background\":true"));

    tokio::time::timeout(Duration::from_secs(3), async_callback_done.notified())
        .await
        .expect("async collab_send callback should wake caller main session");
    let cb = observed_callback.lock().unwrap();
    assert!(cb.contains("from `n1`"));
    assert!(cb.contains("ASYNC_DELIVERABLE_FROM_N1"));
}

