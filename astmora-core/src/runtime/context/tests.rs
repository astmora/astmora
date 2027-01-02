use chrono::Utc;
use tempfile::tempdir;

use crate::{
    domain::{AgentConfig, DataPaths, HotSession, SessionEntry, SessionKind, HUB_AGENT_ID},
    llm::{ImageAttachment, MessageRole, ToolCall},
    memory::{MemoryKind, MemoryScope, MemoryStore, MemoryTier},
};

use super::rehydrate::*;
use super::repo_map::*;
use super::*;

fn entry(seq: i64, role: MessageRole, content: impl Into<String>) -> SessionEntry {
    SessionEntry {
        seq,
        role,
        content: content.into(),
        thinking: None,
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        tool_name: None,
        tool_path: None,
        tool_paths: Vec::new(),
        responses_output: Vec::new(),
        created_at: Utc::now(),
    }
}

#[test]
fn mounts_plugins_and_isolated_window_capabilities_and_computes_itemized_budget() {
    let tmp = tempdir().unwrap();
    let cap_root = tmp.path().join("capabilities");
    let coding_dir = cap_root.join("plugins/coding");
    std::fs::create_dir_all(coding_dir.join("scripts")).unwrap();
    std::fs::write(
        coding_dir.join("PLUGIN.yaml"),
        "id: coding\nname: Coding\nversion: 1.0.0\ndescription: Implement feature cleanly\nrequired_tools: [read, bash]\n",
    )
    .unwrap();
    std::fs::write(coding_dir.join("PROMPT.md"), "CODING_PLUGIN_PROMPT").unwrap();
    std::fs::write(coding_dir.join("QUALITY_BAR.md"), "Tests must exit 0.").unwrap();
    std::fs::write(
        coding_dir.join("SKILL.md"),
        "---\nname: coding\ndescription: Implement feature in fork\n---\nFull fork SOP body.\n",
    )
    .unwrap();
    std::fs::write(coding_dir.join("scripts/verify.py"), "print('ok')\n").unwrap();

    // Second plugin owned by the same agent to prove 1-capability-per-window isolation!
    let vis_dir = cap_root.join("plugins/visual-creative");
    std::fs::create_dir_all(&vis_dir).unwrap();
    std::fs::write(
        vis_dir.join("PLUGIN.yaml"),
        "id: visual-creative\nname: Visual Creative\nversion: 1.0.0\ndescription: Generate key visuals\n",
    )
    .unwrap();
    std::fs::write(vis_dir.join("PROMPT.md"), "VISUAL_ONLY_DIRECTION").unwrap();
    std::fs::write(
        vis_dir.join("SKILL.md"),
        "---\nname: visual-creative\ndescription: Generate key visuals\n---\nVISUAL_SKILL_BODY\n",
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    memory
        .write_memory(
            &MemoryScope::Agent(HUB_AGENT_ID.into()),
            MemoryKind::Fact,
            "用户偏好结论先行",
            MemoryTier::Hot,
        )
        .unwrap();

    let mgr = ContextManager::new(
        memory,
        CapabilityRegistry::new(&cap_root),
        CompactPolicy::default(),
        tmp.path(),
    );

    let mut agent = AgentConfig::default_hub();
    agent.plugins = vec!["coding".into(), "visual-creative".into()];

    let mut main_session = HotSession::new_main(HUB_AGENT_ID);
    main_session.summary = Some("前情摘要：已完成 LLM 迁移。".into());
    main_session
        .entries
        .push(entry(1, MessageRole::User, "开始下一步"));

    let main_ctx = mgr
        .assemble(
            &agent,
            &main_session,
            AssembleOptions {
                available_acp_agents: &["claude".into()],
                allow_fork: true,
                ..Default::default()
            },
        )
        .unwrap();

    // Main mounts lightweight scoped skill summaries without expanding heavy full bodies unless concise,
    // and keeps isolated plugin bodies cleanly scoped when opening Fork windows.
    assert!(main_ctx.system_prompt.contains("coding"));
    assert!(main_ctx.system_prompt.contains("visual-creative"));
    assert!(!main_ctx.system_prompt.contains("VISUAL_ONLY_DIRECTION"));
    assert!(main_ctx.system_prompt.contains("用户偏好结论先行"));
    assert!(main_ctx.budget.mounted_capabilities.is_empty());
    assert!(main_ctx.budget.capability_tokens > 0);
    assert!(main_ctx.budget.hot_memory_tokens > 0);
    assert!(main_ctx.budget.summary_tokens > 0);
    assert!(main_ctx.budget.tools_tokens > 0);

    // Single-capability Fork window mounting `coding`:
    // expands `coding` SKILL.md + scripts path, and STRICTLY excludes `visual-creative`!
    let mut fork_session = HotSession::new_main(HUB_AGENT_ID);
    fork_session.id = "fork-001".into();
    fork_session.kind = SessionKind::Fork;
    fork_session.goal = Some("Implement context manager".into());
    fork_session.capability = Some("coding".into());
    let fork_ctx = mgr
        .assemble(&agent, &fork_session, AssembleOptions::default())
        .unwrap();
    assert_eq!(fork_ctx.budget.mounted_capabilities, vec!["coding"]);
    assert!(fork_ctx.system_prompt.contains("Full fork SOP body."));
    assert!(fork_ctx.system_prompt.contains("verify.py"));
    assert!(fork_ctx.system_prompt.contains("SKILL.md"));
    assert!(
        !fork_ctx.system_prompt.contains("VISUAL_ONLY_DIRECTION"),
        "1-capability fork window must NOT leak unrelated capability prompts"
    );
    assert!(!fork_ctx.system_prompt.contains("VISUAL_SKILL_BODY"));
}

#[test]
fn emergency_safety_valve_trims_oldest_turns_and_preserves_latest_user_turn() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    let policy = ContextPolicy::from_compact_policy(CompactPolicy {
        context_tokens: 600,
        soft_watermark_ratio: 0.50,
        keep_recent_entries: 2,
        min_compactable_entries: 2,
    });
    let mgr = ContextManager::with_policy(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        policy,
        tmp.path(),
    );

    let agent = AgentConfig::default_hub();
    let mut session = HotSession::new_main(HUB_AGENT_ID);
    // Add old assistant(tool_call) + tool + old user image + huge old turns + latest user turn.
    session
        .entries
        .push(entry(1, MessageRole::User, "old turn ".repeat(120)));
    let mut asst = entry(2, MessageRole::Assistant, "calling tool");
    asst.tool_calls.push(ToolCall {
        id: "tc1".into(),
        name: "read".into(),
        arguments: serde_json::json!({"path": "a.rs"}),
    });
    session.entries.push(asst);
    let mut tool_msg = entry(3, MessageRole::Tool, "big output ".repeat(200));
    tool_msg.tool_call_id = Some("tc1".into());
    tool_msg.tool_name = Some("read".into());
    session.entries.push(tool_msg);

    let mut img_entry = entry(4, MessageRole::User, "old screenshot");
    img_entry.images.push(ImageAttachment {
        mime_type: "image/png".into(),
        data_base64: "AAAA".into(),
    });
    session.entries.push(img_entry);
    session
        .entries
        .push(entry(5, MessageRole::Assistant, "saw old screenshot"));
    session
        .entries
        .push(entry(6, MessageRole::User, "CRITICAL_LATEST_USER_MESSAGE"));

    let ctx = mgr
        .assemble(&agent, &session, AssembleOptions::default())
        .unwrap();

    assert!(ctx.budget.emergency_trimmed);
    assert!(ctx.budget.emergency_dropped_messages > 0);
    // Latest user message MUST NEVER be dropped, and no orphaned Tool message at start!
    let non_sys = &ctx.messages[1..];
    assert_ne!(non_sys[0].role, MessageRole::Tool);
    assert!(non_sys
        .iter()
        .any(|m| m.content.contains("CRITICAL_LATEST_USER_MESSAGE")));
}

#[test]
fn caps_oversized_hot_memory_cleanly_at_line_boundary() {
    let huge = (0..300)
        .map(|i| format!("- 第 {i} 条历史事实记录，包含足够多的中文描述用于测试预算截断保护机制"))
        .collect::<Vec<_>>()
        .join("\n");
    let (capped, truncated) = cap_markdown_to_budget(&huge, 400);
    assert!(truncated);
    assert!(capped.contains("hot memory truncated"));
    assert!(estimate_text_tokens(&capped) <= 440);
}

#[test]
fn mounts_domain_agent_and_extra_scoped_skills_with_paths() {
    let tmp = tempdir().unwrap();
    let cap_root = tmp.path().join("capabilities");
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    // 1. Domain skill under `.data/domains/projects__mijia-hub/skills/mijia-verify/`
    let dom_skill_dir = paths
        .domain_skills_dir("projects/mijia-hub")
        .unwrap()
        .join("mijia-verify");
    std::fs::create_dir_all(dom_skill_dir.join("scripts")).unwrap();
    std::fs::write(
        dom_skill_dir.join("SKILL.md"),
        "---\nname: mijia-verify\ndescription: Verify UDP 54321 gateway\n---\nDOMAIN_SKILL_BODY\n",
    )
    .unwrap();
    std::fs::write(dom_skill_dir.join("scripts/verify_udp.sh"), "#!/bin/sh\n").unwrap();

    // 2. Agent-private skill under `.data/agents/mijia-lead/skills/my-tip/`
    let agent_skill_dir = paths.agent_skills_dir("mijia-lead").join("my-tip");
    std::fs::create_dir_all(&agent_skill_dir).unwrap();
    std::fs::write(
        agent_skill_dir.join("SKILL.md"),
        "---\nname: my-tip\ndescription: Personal debugging checklist\n---\nAGENT_SKILL_BODY\n",
    )
    .unwrap();

    // 3. Global `extra_skills` under `capabilities/skills/shared-qa/`
    let extra_dir = cap_root.join("skills/shared-qa");
    std::fs::create_dir_all(&extra_dir).unwrap();
    std::fs::write(
        extra_dir.join("SKILL.md"),
        "---\nname: shared-qa\ndescription: Global QA checklist\n---\nEXTRA_SKILL_BODY\n",
    )
    .unwrap();

    let memory = MemoryStore::open(paths).unwrap();
    let mgr = ContextManager::new(
        memory,
        CapabilityRegistry::new(&cap_root),
        CompactPolicy::default(),
        tmp.path(),
    );

    let mut agent = AgentConfig::default_hub();
    agent.id = "mijia-lead".into();
    agent.is_hub = false;
    agent.owned_projects = vec!["projects/mijia-hub".into()];
    agent.extra_skills = vec!["shared-qa".into()];

    // Main session gets lightweight index + paths (no full bodies).
    let main_sess = HotSession::new_main("mijia-lead");
    let main_ctx = mgr
        .assemble(&agent, &main_sess, AssembleOptions::default())
        .unwrap();
    assert!(main_ctx
        .system_prompt
        .contains("[domain:projects/mijia-hub] `mijia-verify`"));
    assert!(main_ctx.system_prompt.contains("verify_udp.sh"));
    assert!(main_ctx
        .system_prompt
        .contains("[agent:mijia-lead] `my-tip`"));
    assert!(main_ctx.system_prompt.contains("[extra] `shared-qa`"));
    assert!(!main_ctx.system_prompt.contains("DOMAIN_SKILL_BODY"));

    // Fork session inline-expands compact scoped skills with script paths.
    let mut fork_sess = HotSession::new_main("mijia-lead");
    fork_sess.id = "fork-scoped".into();
    fork_sess.kind = SessionKind::Fork;
    let fork_ctx = mgr
        .assemble(&agent, &fork_sess, AssembleOptions::default())
        .unwrap();
    assert!(fork_ctx.system_prompt.contains("DOMAIN_SKILL_BODY"));
    assert!(fork_ctx.system_prompt.contains("AGENT_SKILL_BODY"));
    assert!(fork_ctx.system_prompt.contains("EXTRA_SKILL_BODY"));
    assert!(fork_ctx.system_prompt.contains("verify_udp.sh"));
}

#[test]
fn acp_rehydration_tail_preserves_newest_turns_and_tool_breadcrumbs_under_budget() {
    let mut entries = Vec::new();
    // 12 older turns with very large text so budget forces omission of earliest entries
    for i in 1..=12 {
        let big = format!("OLD_TURN_{i} {}", "lorem ipsum ".repeat(260));
        entries.push(entry(i * 2 - 1, MessageRole::User, big));
        entries.push(entry(i * 2, MessageRole::Assistant, format!("OLD_ANS_{i}")));
    }
    // Recent tool-only assistant step + newest user/assistant exchange
    let mut tool_step = entry(25, MessageRole::Assistant, "");
    tool_step.tool_calls = vec![ToolCall {
        id: "tc1".into(),
        name: "file_edit".into(),
        arguments: serde_json::json!({"path": "src/runtime/engine.rs"}),
    }];
    entries.push(tool_step);
    entries.push(entry(26, MessageRole::User, "LATEST_USER_QUESTION_999"));
    entries.push(entry(
        27,
        MessageRole::Assistant,
        "LATEST_ASSISTANT_ANSWER_999",
    ));
    // Current turn user entry (should be excluded via exclude_last_seq)
    entries.push(entry(28, MessageRole::User, "CURRENT_TURN_EXCLUDED"));

    let tail = render_acp_rehydration_tail(&entries, Some(28));
    assert!(
        tail.contains("LATEST_USER_QUESTION_999") && tail.contains("LATEST_ASSISTANT_ANSWER_999"),
        "newest turns must always be preserved intact: {tail}"
    );
    assert!(
        tail.contains("file_edit(src/runtime/engine.rs)"),
        "tool breadcrumb should be included in handoff tail: {tail}"
    );
    assert!(
        !tail.contains("CURRENT_TURN_EXCLUDED"),
        "excluded current seq must not appear in tail"
    );
    assert!(
        !tail.contains("OLD_TURN_1 "),
        "oldest bulky turns should be dropped first when exceeding budget"
    );
    assert!(
        tail.contains("earlier conversation entries omitted"),
        "omission marker should note earlier entries were omitted"
    );
}

#[test]
fn append_only_assembly_keeps_prefix_byte_identical_across_reads_writes_and_images() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    let mgr = ContextManager::new(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        CompactPolicy::default(),
        tmp.path(),
    );

    let agent = AgentConfig::default_hub();
    let mut session = HotSession::new_main(HUB_AGENT_ID);
    session
        .entries
        .push(entry(1, MessageRole::User, "Build the app"));

    let mut snapshots: Vec<Vec<LlmMessage>> = Vec::new();
    let mut seq = 2i64;
    for round in 0..8 {
        let mut asst = entry(seq, MessageRole::Assistant, format!("round {round}"));
        let call_id = format!("tc-{round}");
        asst.tool_calls.push(ToolCall {
            id: call_id.clone(),
            name: if round % 2 == 0 { "read" } else { "edit" }.into(),
            arguments: serde_json::json!({ "path": "app.js" }),
        });
        seq += 1;
        let mut tool = entry(
            seq,
            MessageRole::Tool,
            format!("payload-{round}-{}", "x".repeat(3500)),
        );
        tool.tool_call_id = Some(call_id);
        tool.tool_name = Some(if round % 2 == 0 { "read" } else { "edit" }.into());
        tool.tool_path = Some("/repo/app.js".into());
        seq += 1;
        session.entries.push(asst);
        session.entries.push(tool);

        if round % 2 == 1 {
            let mut img = entry(
                seq,
                MessageRole::User,
                "[Attached image(s) from read: shot.png]",
            );
            img.images.push(ImageAttachment {
                mime_type: "image/png".into(),
                data_base64: format!("IMG{round}"),
            });
            seq += 1;
            session.entries.push(img);
        }

        let ctx = mgr
            .assemble(&agent, &session, AssembleOptions::default())
            .unwrap();
        assert!(!ctx.budget.emergency_trimmed);
        assert_eq!(ctx.budget.stale_file_snapshots, 0);
        assert_eq!(ctx.budget.folded_tool_outputs, 0);
        assert_eq!(ctx.budget.folded_image_messages, 0);
        if let Some(prev) = snapshots.last() {
            assert_eq!(
                ctx.messages[..prev.len()],
                prev[..],
                "round {round} mutated an earlier KV-cache prefix message!"
            );
        }
        snapshots.push(ctx.messages);
    }
}

#[test]
fn emergency_hysteresis_anchor_pins_single_turn_user_prompt_and_freezes_prefix() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    let policy = ContextPolicy::from_compact_policy(CompactPolicy {
        context_tokens: 4_000,
        soft_watermark_ratio: 0.65,
        keep_recent_entries: 2,
        min_compactable_entries: 2,
    });
    let mgr = ContextManager::with_policy(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        policy,
        tmp.path(),
    );

    let agent = AgentConfig::default_hub();
    let mut session = HotSession::new_main(HUB_AGENT_ID);
    // Single-turn marathon session: ONE real user prompt followed by many tool rounds + screenshot.
    session
        .entries
        .push(entry(1, MessageRole::User, "MASTER_TASK_SPEC_KEEP_ME"));

    let mut seq = 2i64;
    for r in 0..16 {
        let mut a = entry(
            seq,
            MessageRole::Assistant,
            format!("step {r} {}", "plan ".repeat(40)),
        );
        let cid = format!("c{r}");
        a.tool_calls.push(ToolCall {
            id: cid.clone(),
            name: "bash".into(),
            arguments: serde_json::json!({ "command": "test" }),
        });
        seq += 1;
        let mut t = entry(
            seq,
            MessageRole::Tool,
            format!("output-{r} {}", "word ".repeat(200)),
        );
        t.tool_call_id = Some(cid);
        t.tool_name = Some("bash".into());
        seq += 1;
        session.entries.push(a);
        session.entries.push(t);
    }
    // Synthetic screenshot attachment at tail MUST NOT fool emergency trim into dropping seq=1!
    let mut shot = entry(
        seq,
        MessageRole::User,
        "[Attached image(s) from read: home.png]",
    );
    shot.images.push(ImageAttachment {
        mime_type: "image/png".into(),
        data_base64: "AAAA".into(),
    });
    seq += 1;
    session.entries.push(shot);

    let first = mgr
        .assemble(&agent, &session, AssembleOptions::default())
        .unwrap();
    assert!(first.budget.emergency_trimmed);
    let anchor = first
        .emergency_anchor
        .expect("hard-watermark trim must return sticky EmergencyPrefixAnchor");
    assert_eq!(anchor.preserve_first_user_seq, Some(1));
    assert_eq!(
        first.messages[1].content, "MASTER_TASK_SPEC_KEEP_ME",
        "original task prompt must stay pinned at messages[1]"
    );
    assert_ne!(first.messages[2].role, MessageRole::Tool);

    // Next 3 rounds append modest tool exchanges within the ~32% hysteresis headroom:
    // carrying `anchor` MUST keep the entire prior prefix 100% byte-identical (zero thrash)!
    let mut prev_msgs = first.messages.clone();
    let mut active_anchor = anchor;
    for extra in 0..3 {
        let mut a = entry(seq, MessageRole::Assistant, format!("follow-up {extra}"));
        let cid = format!("f{extra}");
        a.tool_calls.push(ToolCall {
            id: cid.clone(),
            name: "read".into(),
            arguments: serde_json::json!({ "path": "a.js" }),
        });
        seq += 1;
        let mut t = entry(seq, MessageRole::Tool, format!("ok {extra}"));
        t.tool_call_id = Some(cid);
        t.tool_name = Some("read".into());
        t.tool_path = Some("/repo/a.js".into());
        seq += 1;
        session.entries.push(a);
        session.entries.push(t);

        let next = mgr
            .assemble(
                &agent,
                &session,
                AssembleOptions {
                    emergency_anchor: Some(active_anchor),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            next.emergency_anchor,
            Some(active_anchor),
            "hysteresis runway must NOT re-cut anchor on modest growth (round {extra})"
        );
        assert_eq!(
            next.messages[..prev_msgs.len()],
            prev_msgs[..],
            "sticky anchor MUST keep prefix byte-identical across subsequent round {extra}"
        );
        prev_msgs = next.messages;
        active_anchor = next.emergency_anchor.unwrap();
    }
}

#[test]
fn context_reserves_output_tokens_honors_forced_trim_and_pins_user_prompt_with_summary() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    let mgr = ContextManager::with_policy(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        ContextPolicy::default(),
        tmp.path(),
    );
    let agent = AgentConfig::default_hub();
    let mut session = HotSession::new_main(HUB_AGENT_ID);
    session.summary = Some("Previous milestone archived cleanly.".into());
    session
        .entries
        .push(entry(1, MessageRole::User, "ROOT_USER_PROMPT_MUST_SURVIVE"));

    let mut seq = 2i64;
    for r in 0..8 {
        let cid = format!("tc-{r}");
        let mut a = entry(
            seq,
            MessageRole::Assistant,
            format!("step {r} {}", "tok ".repeat(220)),
        );
        a.tool_calls.push(crate::llm::ToolCall {
            id: cid.clone(),
            name: "bash".into(),
            arguments: serde_json::json!({ "command": "echo ok" }),
        });
        seq += 1;
        let mut t = entry(
            seq,
            MessageRole::Tool,
            format!("out-{r} {}", "res ".repeat(80)),
        );
        t.tool_call_id = Some(cid);
        t.tool_name = Some("bash".into());
        seq += 1;
        session.entries.push(a);
        session.entries.push(t);
    }

    // Output reserve subtraction when context_tokens > reserve * 2.
    let budgeted = mgr
        .assemble(
            &agent,
            &session,
            AssembleOptions {
                context_tokens_override: Some(100_000),
                max_output_tokens_reserve: Some(20_000),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(budgeted.budget.context_tokens, 100_000);
    assert_eq!(budgeted.budget.hard_threshold_tokens, 80_000);

    // Forced trim ratio forces emergency trim even when session would otherwise fit,
    // and original prompt (seq=1) stays pinned even when `session.summary` is present!
    let forced = mgr
        .assemble(
            &agent,
            &session,
            AssembleOptions {
                context_tokens_override: Some(4_000),
                force_emergency_trim_ratio: Some(0.35),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(forced.budget.emergency_trimmed);
    assert!(forced
        .messages
        .iter()
        .any(|m| m.role == MessageRole::User && m.content == "ROOT_USER_PROMPT_MUST_SURVIVE"));
}

#[test]
fn worktree_session_uses_worktree_cwd_as_prompt_workspace_and_exposes_direct_tools() {
    let tmp = tempdir().unwrap();
    let wt_dir = tmp
        .path()
        .join(".astmora")
        .join("worktrees")
        .join("chat-wt1");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    let mgr = ContextManager::with_policy(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        ContextPolicy::default(),
        tmp.path(),
    );
    let mut agent = AgentConfig::default_hub();
    agent.id = "coder".into();
    agent.is_hub = false;
    agent.category = "engineering".into();

    let mut session = HotSession::new_main(&agent.id);
    session.id = "chat-wt1".into();
    session.cwd = Some(wt_dir.display().to_string());

    let assembled = mgr
        .assemble(&agent, &session, AssembleOptions::default())
        .unwrap();
    let sys_prompt = assembled
        .messages
        .iter()
        .find(|m| m.role == MessageRole::System)
        .map(|m| m.content.as_str())
        .unwrap_or("");
    assert!(
        sys_prompt.contains(&format!("- workspace_root: `{}`", wt_dir.display())),
        "worktree session prompt must expose worktree path as workspace_root:\n{sys_prompt}"
    );
    assert!(
        sys_prompt.contains("isolated Git worktree"),
        "worktree session prompt must warn to stay inside isolated worktree"
    );
    assert!(assembled.tools.iter().any(|t| t.name == "edit"));
    assert!(assembled.tools.iter().any(|t| t.name == "write"));
    assert!(assembled.tools.iter().any(|t| t.name == "bash"));
}

#[test]
fn lean_task_window_dynamic_tool_assembly_and_credential_auto_mount() {
    let tmp = tempdir().unwrap();
    let wt_dir = tmp
        .path()
        .join(".astmora")
        .join("worktrees")
        .join("chat-wt2");
    std::fs::create_dir_all(wt_dir.join("src")).unwrap();
    std::fs::write(wt_dir.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();
    std::fs::write(wt_dir.join("src/lib.rs"), "pub fn ok() {}\n").unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let creds = CredentialStore::open(paths.data_dir(), paths.db_path()).unwrap();
    let mgr = ContextManager::with_policy(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        ContextPolicy::default(),
        tmp.path(),
    )
    .with_credentials(creds.clone());

    let mut agent = AgentConfig::default_hub();
    agent.id = "coder".into();
    agent.is_hub = false;
    agent.category = "engineering".into();

    // 1. Lean `chat-*` task window mounts only core 9 coding tools + `activate_tools` (10 total)
    let mut chat_sess = HotSession::new_main(&agent.id);
    chat_sess.id = "chat-wt2".into();
    chat_sess.cwd = Some(wt_dir.display().to_string());
    let chat_ctx = mgr
        .assemble(&agent, &chat_sess, AssembleOptions::default())
        .unwrap();
    let tool_names: Vec<&str> = chat_ctx.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        tool_names,
        vec![
            "read",
            "glob",
            "grep",
            "symbols",
            "write",
            "edit",
            "apply_patch",
            "bash",
            "codemode",
            "activate_tools"
        ]
    );
    let sys_chat = &chat_ctx.messages[0].content;
    assert!(sys_chat.contains("## Workspace Files"));
    assert!(sys_chat.contains("src/lib.rs"));
    assert!(!sys_chat.contains("Window Attention & Main-Session DAG Discipline"));

    // 2. `Fork` window adds `session_done` while staying lean
    let mut fork_sess = HotSession::new_main(&agent.id);
    fork_sess.id = "fork-1".into();
    fork_sess.kind = SessionKind::Fork;
    let fork_ctx = mgr
        .assemble(&agent, &fork_sess, AssembleOptions::default())
        .unwrap();
    assert_eq!(fork_ctx.tools.len(), 11);
    assert!(fork_ctx.tools.iter().any(|t| t.name == "session_done"));
    assert!(fork_ctx.tools.iter().any(|t| t.name == "codemode"));

    // 3. `activated_tool_groups` dynamically unlocks web / browser / credential
    chat_sess.activated_tool_groups = vec!["web".into(), "browser".into(), "credential".into()];
    let expanded = mgr
        .assemble(&agent, &chat_sess, AssembleOptions::default())
        .unwrap();
    assert!(expanded.tools.iter().any(|t| t.name == "web_search"));
    assert!(expanded.tools.iter().any(|t| t.name == "workbench_browser"));
    assert!(expanded.tools.iter().any(|t| t.name == "credential"));

    // 4. Specialist `main` omits `credential` when 0 credentials exist, then auto-mounts once saved
    let main_sess = HotSession::new_main(&agent.id);
    let main_no_cred = mgr
        .assemble(&agent, &main_sess, AssembleOptions::default())
        .unwrap();
    assert!(!main_no_cred.tools.iter().any(|t| t.name == "credential"));

    creds
        .upsert(crate::domain::UpsertCredentialRequest {
            id: "gh".into(),
            kind: Some(crate::domain::CredentialKind::BearerToken),
            system: Some("github".into()),
            secrets: Some(std::collections::BTreeMap::from([(
                "token".into(),
                "t".into(),
            )])),
            ..Default::default()
        })
        .unwrap();
    let main_with_cred = mgr
        .assemble(&agent, &main_sess, AssembleOptions::default())
        .unwrap();
    assert!(main_with_cred.tools.iter().any(|t| t.name == "credential"));
}

#[test]
fn lean_tool_surface_reduces_main_tokens_and_preserves_prefix_on_activate() {
    let tmp = tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("src")).unwrap();
    std::fs::write(tmp.path().join("src/lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    let mgr = ContextManager::with_policy(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        ContextPolicy::default(),
        tmp.path(),
    );
    let mut agent = AgentConfig::default_hub();
    agent.id = "coder".into();
    agent.is_hub = false;
    agent.category = "engineering".into();

    let mut sess = HotSession::new_main(&agent.id);

    // Lean default Main session omits secondary groups behind `activate_tools`.
    let lean_ctx = mgr
        .assemble(
            &agent,
            &sess,
            AssembleOptions {
                allow_fork: true,
                tool_surface_override: Some(ToolSurfaceMode::Lean),
                ..Default::default()
            },
        )
        .unwrap();
    let full_ctx = mgr
        .assemble(
            &agent,
            &sess,
            AssembleOptions {
                allow_fork: true,
                tool_surface_override: Some(ToolSurfaceMode::Full),
                ..Default::default()
            },
        )
        .unwrap();

    let reduction =
        1.0 - (lean_ctx.budget.tools_tokens as f64 / full_ctx.budget.tools_tokens.max(1) as f64);
    assert!(
            reduction >= 0.40,
            "expected >=40% tool token reduction under Lean Main surface, got {:.1}% (lean={}, full={})",
            reduction * 100.0,
            lean_ctx.budget.tools_tokens,
            full_ctx.budget.tools_tokens
        );
    let base_names: Vec<&str> = lean_ctx.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(base_names.last().copied(), Some("activate_tools"));

    // Activating `web` strictly appends at tail without shifting core tools or `activate_tools`.
    sess.activated_tool_groups = vec!["web".into()];
    let after_web = mgr
        .assemble(
            &agent,
            &sess,
            AssembleOptions {
                allow_fork: true,
                tool_surface_override: Some(ToolSurfaceMode::Lean),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(after_web.tools[..lean_ctx.tools.len()], lean_ctx.tools[..]);
    let tail_names: Vec<&str> = after_web.tools[lean_ctx.tools.len()..]
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(tail_names, vec!["web_search", "web_fetch"]);
}

#[test]
fn compact_repo_map_annotates_large_files_and_manifest_summary() {
    let tmp = tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("src")).unwrap();
    std::fs::create_dir_all(tmp.path().join("docs")).unwrap();
    std::fs::write(
        tmp.path().join("Cargo.toml"),
        "[package]\nname = \"mini_eng\"\nedition = \"2021\"\n\n[dependencies]\n# none\n",
    )
    .unwrap();
    std::fs::write(tmp.path().join("src/lib.rs"), "pub fn ok() {}\n").unwrap();
    std::fs::write(tmp.path().join("docs/big.log"), vec![b'a'; 20 * 1024]).unwrap();

    let map = render_compact_repo_map(tmp.path(), 48);
    assert!(map.contains("docs/big.log (20KB)"), "got:\n{map}");
    assert!(
        map.contains("- Manifest (Cargo.toml): package=\"mini_eng\", edition=\"2021\", deps=none"),
        "got:\n{map}"
    );

    let dep_dir = tempdir().unwrap();
    std::fs::write(
            dep_dir.path().join("Cargo.toml"),
            "[package]\nname = \"app\"\nedition = \"2021\"\n\n[dependencies]\nserde = \"1\"\n\n[dependencies.tokio]\nversion = \"1\"\n",
        )
        .unwrap();
    std::fs::write(
            dep_dir.path().join("package.json"),
            "{\"name\":\"web\",\"dependencies\":{\"react\":\"^19\",\"zod\":\"^3\"},\"devDependencies\":{\"vite\":\"^6\"}}",
        )
        .unwrap();
    let dep_map = render_compact_repo_map(dep_dir.path(), 48);
    assert!(
        dep_map.contains(
            "- Manifest (Cargo.toml): package=\"app\", edition=\"2021\", deps=[serde, tokio]"
        ),
        "got:\n{dep_map}"
    );
    assert!(
        dep_map.contains("- Manifest (package.json): name=\"web\", deps=[react, zod], dev_deps=1"),
        "got:\n{dep_map}"
    );
}

#[test]
fn compact_repo_map_includes_complete_count_and_cross_file_symbol_imports() {
    let tmp = tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("src")).unwrap();
    std::fs::write(
        tmp.path().join("Cargo.toml"),
        "[package]\nname = \"mini_eng\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("src/ast.rs"),
        "pub enum Expr {\n    Num(i64),\n}\n",
    )
    .unwrap();
    std::fs::write(
            tmp.path().join("src/eval.rs"),
            "use crate::ast::Expr;\n\npub fn eval_expr() -> i64 {\n    0\n}\n\n#[cfg(test)]\nmod tests {\n    fn test_skip() {}\n}\n",
        )
        .unwrap();
    std::fs::write(
        tmp.path().join("src/config.rs"),
        "pub struct AppConfig {\n    pub port: u16,\n}\n",
    )
    .unwrap();

    let map = render_compact_repo_map(tmp.path(), 48);
    assert!(
        map.contains("## Workspace Files (complete, 4 files)"),
        "missing complete header:\n{map}"
    );
    assert!(map.contains("- Symbols:"), "missing symbols header:\n{map}");
    assert!(
        map.contains("src/eval.rs (uses ast): fn eval_expr"),
        "missing cross-file import & fn:\n{map}"
    );
    assert!(
        map.contains("src/config.rs: struct AppConfig"),
        "missing struct symbol:\n{map}"
    );
    assert!(
        !map.contains("test_skip") && !map.contains("mod tests"),
        "unit tests leaked into symbol map:\n{map}"
    );
}

#[test]
fn large_repo_map_prioritizes_source_layout_and_internal_python_symbols() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join(".github/workflows")).unwrap();
    std::fs::create_dir_all(root.join("changelog")).unwrap();
    std::fs::create_dir_all(root.join("doc/en")).unwrap();
    std::fs::create_dir_all(root.join("bench")).unwrap();
    std::fs::create_dir_all(root.join("testing")).unwrap();
    std::fs::create_dir_all(root.join("src/my_pkg")).unwrap();

    std::fs::write(
        root.join("pyproject.toml"),
        "[project]\nname = \"my_pkg\"\nrequires-python = \">=3.10\"\ndependencies = [\"pluggy\"]\n",
    )
    .unwrap();
    for i in 0..25 {
        std::fs::write(
            root.join(format!(".github/workflows/ci_{i:02}.yml")),
            "on: push\n",
        )
        .unwrap();
        std::fs::write(root.join(format!("changelog/{i:04}.bugfix.rst")), "fixed\n").unwrap();
    }
    for i in 0..10 {
        std::fs::write(
            root.join(format!("testing/test_case_{i:02}.py")),
            format!("def test_case_{i}():\n    assert True\n"),
        )
        .unwrap();
    }
    std::fs::write(root.join("doc/en/guide.rst"), "Guide\n=====\n").unwrap();
    std::fs::write(root.join("bench/perf.py"), "def bench_loop():\n    pass\n").unwrap();
    std::fs::write(root.join("src/my_pkg/__init__.py"), "").unwrap();

    // Include a >40KB core source file with internal package imports.
    let mut big_py = String::from(
            "from my_pkg.helpers import HelperEngine\n\nclass CoreRouter:\n    def route(self):\n        return 1\n\n",
        );
    big_py.push_str(&format!("# {}\n", "x".repeat(42 * 1024)));
    std::fs::write(root.join("src/my_pkg/core_router.py"), big_py).unwrap();
    std::fs::write(
        root.join("src/my_pkg/helpers.py"),
        "class HelperEngine:\n    def run(self):\n        pass\n",
    )
    .unwrap();
    for i in 0..46 {
        std::fs::write(
            root.join(format!("src/my_pkg/mod_{i:02}.py")),
            format!("def fn_{i}():\n    return {i}\n"),
        )
        .unwrap();
    }

    let map = render_compact_repo_map(root, 48);
    assert!(
        map.contains("## Workspace Files (source-prioritized 48 of "),
        "missing source-prioritized header:\n{map}"
    );
    assert!(map.contains("- Layout:"), "missing - Layout rollup:\n{map}");
    assert!(
        map.contains("src/my_pkg (49)"),
        "missing src/my_pkg count:\n{map}"
    );
    assert!(
        map.contains("src/my_pkg/core_router.py"),
        "src file crowded out by changelog/.github:\n{map}"
    );
    assert!(
        !map.contains(".github/workflows/ci_00.yml"),
        ".github should not displace src in top-48:\n{map}"
    );
    assert!(
        map.contains("src/my_pkg/core_router.py (uses my_pkg.helpers): class CoreRouter"),
        "missing >40KB Python symbol/import line:\n{map}"
    );
    assert!(
        !map.contains("test_case_0"),
        "test functions should stay out of Symbols when source modules exist:\n{map}"
    );
}

#[test]
fn marathon_emergency_trim_injects_frozen_work_ledger_preserving_kv_prefix() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    let policy = ContextPolicy::from_compact_policy(CompactPolicy {
        context_tokens: 4_500,
        soft_watermark_ratio: 0.65,
        keep_recent_entries: 2,
        min_compactable_entries: 2,
    });
    let mgr = ContextManager::with_policy(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        policy,
        tmp.path(),
    );

    let agent = AgentConfig::default_hub();
    let mut session = HotSession::new_main(HUB_AGENT_ID);
    session
        .entries
        .push(entry(1, MessageRole::User, "MEGA_FOUR_BUG_FIX_SPEC"));

    let mut seq = 2i64;
    for r in 0..18 {
        let cid = format!("m-{r}");
        let (tname, args, tpath, tpaths, body) = match r % 4 {
                0 => (
                    "read",
                    serde_json::json!({ "path": "src/_pytest/doctest.py" }),
                    Some("/repo/src/_pytest/doctest.py".to_owned()),
                    Vec::new(),
                    serde_json::json!({
                        "ok": true, "kind": "text", "path": "/repo/src/_pytest/doctest.py",
                        "content": format!("L1: def runtest(): pass # {}", "x".repeat(2800))
                    })
                    .to_string(),
                ),
                1 => (
                    "edit",
                    serde_json::json!({ "path": "src/_pytest/doctest.py" }),
                    Some("/repo/src/_pytest/doctest.py".to_owned()),
                    Vec::new(),
                    serde_json::json!({
                        "ok": true, "path": "/repo/src/_pytest/doctest.py", "replacements": 1
                    })
                    .to_string(),
                ),
                2 => (
                    "apply_patch",
                    serde_json::json!({ "patch": "..." }),
                    Some("/repo/src/_pytest/nodes.py".to_owned()),
                    vec!["/repo/src/_pytest/nodes.py".to_owned()],
                    serde_json::json!({
                        "ok": true, "updated": ["/repo/src/_pytest/nodes.py"]
                    })
                    .to_string(),
                ),
                _ => (
                    "bash",
                    serde_json::json!({ "command": format!("python3 -m pytest round_{r}.py") }),
                    None,
                    Vec::new(),
                    serde_json::json!({
                        "ok": r != 3,
                        "exit_code": if r == 3 { 1 } else { 0 },
                        "stdout": if r == 3 { "".to_owned() } else { format!("{}passed in 0.2s\n", "ok ".repeat(300)) },
                        "stderr": if r == 3 { format!("{}FAILED round_3.py::test_fail\n", "trace ".repeat(260)) } else { String::new() },
                    })
                    .to_string(),
                ),
            };

        let mut a = entry(
            seq,
            MessageRole::Assistant,
            format!("Investigated bug phase {r} {}", "ctx ".repeat(110)),
        );
        a.tool_calls.push(ToolCall {
            id: cid.clone(),
            name: tname.into(),
            arguments: args,
        });
        seq += 1;
        let mut t = entry(seq, MessageRole::Tool, body);
        t.tool_call_id = Some(cid);
        t.tool_name = Some(tname.into());
        t.tool_path = tpath;
        t.tool_paths = tpaths;
        seq += 1;
        session.entries.push(a);
        session.entries.push(t);
    }

    let first = mgr
        .assemble(&agent, &session, AssembleOptions::default())
        .unwrap();
    assert!(first.budget.emergency_trimmed);
    let anchor = first.emergency_anchor.expect("anchor must be installed");
    assert_eq!(first.messages[1].content, "MEGA_FOUR_BUG_FIX_SPEC");

    let ledger = &first.messages[2].content;
    assert!(
        ledger.starts_with("[Marathon Context Checkpoint —"),
        "expected checkpoint ledger at messages[2], got:\n{ledger}"
    );
    assert!(
        ledger.contains("Modified files:") && ledger.contains("/repo/src/_pytest/doctest.py"),
        "{ledger}"
    );
    assert!(
        ledger.contains("Modified files:") && ledger.contains("/repo/src/_pytest/nodes.py"),
        "{ledger}"
    );
    assert!(
        ledger.contains("Recent commands:") && ledger.contains("python3 -m pytest"),
        "{ledger}"
    );
    assert!(
        ledger.contains("Earlier notes:") && ledger.contains("Investigated bug phase"),
        "{ledger}"
    );

    let mut prev_msgs = first.messages.clone();
    for extra in 0..3 {
        let cid = format!("tail-{extra}");
        let mut a = entry(seq, MessageRole::Assistant, format!("tail check {extra}"));
        a.tool_calls.push(ToolCall {
            id: cid.clone(),
            name: "bash".into(),
            arguments: serde_json::json!({ "command": "echo ok" }),
        });
        seq += 1;
        let mut t = entry(seq, MessageRole::Tool, "{\"ok\":true,\"exit_code\":0}");
        t.tool_call_id = Some(cid);
        t.tool_name = Some("bash".into());
        seq += 1;
        session.entries.push(a);
        session.entries.push(t);

        let next = mgr
            .assemble(
                &agent,
                &session,
                AssembleOptions {
                    emergency_anchor: Some(anchor),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(next.emergency_anchor, Some(anchor));
        assert_eq!(
            next.messages[..prev_msgs.len()],
            prev_msgs[..],
            "checkpoint ledger and frozen prefix MUST stay byte-identical across round {extra}"
        );
        prev_msgs = next.messages;
    }
}

#[test]
fn marathon_repeated_emergency_trims_advance_drop_boundary_monotonically() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    let policy = ContextPolicy::from_compact_policy(CompactPolicy {
        context_tokens: 4_500,
        soft_watermark_ratio: 0.65,
        keep_recent_entries: 2,
        min_compactable_entries: 2,
    });
    let mgr = ContextManager::with_policy(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        policy,
        tmp.path(),
    );

    let agent = AgentConfig::default_hub();
    let mut session = HotSession::new_main(HUB_AGENT_ID);
    session
        .entries
        .push(entry(1, MessageRole::User, "MARATHON_ROOT_PROMPT"));

    let mut seq = 2i64;
    for r in 0..22 {
        let cid = format!("m1-{r}");
        let mut a = entry(
            seq,
            MessageRole::Assistant,
            format!("phase1 step {r} {}", "pad ".repeat(180)),
        );
        a.tool_calls.push(ToolCall {
            id: cid.clone(),
            name: "edit".into(),
            arguments: serde_json::json!({ "path": "internal/pkg/a.go" }),
        });
        seq += 1;
        let mut t = entry(
            seq,
            MessageRole::Tool,
            serde_json::json!({ "ok": true, "stdout": "log ".repeat(350) }).to_string(),
        );
        t.tool_call_id = Some(cid);
        t.tool_name = Some("edit".into());
        t.tool_path = Some("/repo/internal/pkg/a.go".into());
        seq += 1;
        session.entries.push(a);
        session.entries.push(t);
    }

    let cut1 = mgr
        .assemble(&agent, &session, AssembleOptions::default())
        .unwrap();
    let anchor1 = cut1.emergency_anchor.expect("cut 1 must install anchor");
    let drop1 = anchor1.drop_before_seq.expect("cut 1 must drop prefix");
    assert!(cut1.budget.emergency_dropped_messages > 0);
    assert_eq!(anchor1.preserve_first_user_seq, Some(1));

    // Append more heavy rounds until a second emergency hard-trim triggers.
    for r in 0..14 {
        let cid = format!("m2-{r}");
        let mut a = entry(
            seq,
            MessageRole::Assistant,
            format!("phase2 step {r} {}", "heavy ".repeat(110)),
        );
        a.tool_calls.push(ToolCall {
            id: cid.clone(),
            name: "bash".into(),
            arguments: serde_json::json!({ "command": "go test ./..." }),
        });
        seq += 1;
        let mut t = entry(
            seq,
            MessageRole::Tool,
            serde_json::json!({ "ok": true, "exit_code": 0, "stdout": "ok ".repeat(350) })
                .to_string(),
        );
        t.tool_call_id = Some(cid);
        t.tool_name = Some("bash".into());
        seq += 1;
        session.entries.push(a);
        session.entries.push(t);
    }

    let cut2 = mgr
        .assemble(
            &agent,
            &session,
            AssembleOptions {
                emergency_anchor: Some(anchor1),
                ..Default::default()
            },
        )
        .unwrap();
    let anchor2 = cut2.emergency_anchor.expect("cut 2 must keep anchor");
    let drop2 = anchor2
        .drop_before_seq
        .expect("cut 2 must keep drop boundary");
    assert!(
        drop2 >= drop1,
        "drop_before_seq regressed: drop1={drop1}, drop2={drop2}"
    );
    assert!(
        cut2.budget.emergency_dropped_messages >= cut1.budget.emergency_dropped_messages,
        "dropped count regressed across repeated emergency cuts"
    );
    assert_eq!(cut2.messages[1].content, "MARATHON_ROOT_PROMPT");
    assert!(cut2.messages[2]
        .content
        .starts_with("[Marathon Context Checkpoint —"));
}

#[test]
fn fork_soft_hysteresis_trims_seen_large_reads_while_preserving_unseen_tail_and_kv_prefix() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    let mgr = ContextManager::new(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        CompactPolicy::default(),
        tmp.path(),
    );

    let agent = AgentConfig::default_hub();
    let mut fork_session = HotSession::new_main(HUB_AGENT_ID);
    fork_session.id = "fork-lean1234".into();
    fork_session.kind = SessionKind::Fork;
    fork_session
        .entries
        .push(entry(1, MessageRole::User, "Fix Bug 2 in js_parser"));

    let mut seq = 2i64;
    for r in 0..8 {
        let cid = format!("read-seen-{r}");
        let mut a = entry(seq, MessageRole::Assistant, format!("inspect chunk {r}"));
        a.tool_calls.push(ToolCall {
            id: cid.clone(),
            name: "read".into(),
            arguments: serde_json::json!({ "path": format!("pkg/seen_{r}.go") }),
        });
        seq += 1;
        let mut t = entry(
            seq,
            MessageRole::Tool,
            serde_json::json!({
                "ok": true,
                "kind": "text",
                "path": format!("pkg/seen_{r}.go"),
                "start_line": 1,
                "end_line": 400,
                "total_lines": 1000,
                "content": "var x = 12345; // seen payload padding\n".repeat(750),
            })
            .to_string(),
        );
        t.tool_call_id = Some(cid);
        t.tool_name = Some("read".into());
        t.tool_path = Some(format!("/repo/pkg/seen_{r}.go"));
        seq += 1;
        fork_session.entries.push(a);
        fork_session.entries.push(t);
    }

    // Latest round: just-returned large read not yet seen by the model.
    let mut last_a = entry(seq, MessageRole::Assistant, "read fresh parser slice");
    last_a.tool_calls.push(ToolCall {
        id: "read-unseen".into(),
        name: "read".into(),
        arguments: serde_json::json!({ "path": "pkg/fresh.go" }),
    });
    seq += 1;
    let mut last_t = entry(
        seq,
        MessageRole::Tool,
        serde_json::json!({
            "ok": true,
            "kind": "text",
            "path": "pkg/fresh.go",
            "start_line": 1,
            "end_line": 250,
            "total_lines": 500,
            "content": format!("UNSEEN_FRESH_READ_MARKER\n{}", "fresh line;\n".repeat(3800)),
        })
        .to_string(),
    );
    last_t.tool_call_id = Some("read-unseen".into());
    last_t.tool_name = Some("read".into());
    last_t.tool_path = Some("/repo/pkg/fresh.go".into());
    seq += 1;
    fork_session.entries.push(last_a);
    fork_session.entries.push(last_t);

    let cut1 = mgr
        .assemble(&agent, &fork_session, AssembleOptions::default())
        .unwrap();
    assert!(cut1.budget.emergency_trimmed);
    let anchor1 = cut1
        .emergency_anchor
        .expect("fork hysteresis anchor must be set");
    assert!(
        cut1.budget.entries_tokens < 35_000,
        "expected seen large reads to fold sharply, got {} tokens",
        cut1.budget.entries_tokens
    );
    let tail_msg = cut1.messages.last().expect("trailing unseen tool msg");
    assert!(
        tail_msg.content.contains("UNSEEN_FRESH_READ_MARKER"),
        "trailing unseen tool output must remain verbatim"
    );

    // Append next round and ensure frozen prefix stays 100% byte-identical for KV cache.
    let mut next_a = entry(seq, MessageRole::Assistant, "verify parser fix");
    next_a.tool_calls.push(ToolCall {
        id: "bash-check".into(),
        name: "bash".into(),
        arguments: serde_json::json!({ "command": "go test ./internal/js_parser" }),
    });
    seq += 1;
    let mut next_t = entry(
        seq,
        MessageRole::Tool,
        serde_json::json!({ "ok": true, "exit_code": 0, "stdout": "PASS\n" }).to_string(),
    );
    next_t.tool_call_id = Some("bash-check".into());
    next_t.tool_name = Some("bash".into());
    fork_session.entries.push(next_a);
    fork_session.entries.push(next_t);

    let cut2 = mgr
        .assemble(
            &agent,
            &fork_session,
            AssembleOptions {
                emergency_anchor: Some(anchor1),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(cut2.emergency_anchor, Some(anchor1));
    assert_eq!(
        cut2.messages[..cut1.messages.len()],
        cut1.messages[..],
        "frozen prefix + prior tail must stay byte-identical across subsequent Fork rounds"
    );

    // Verify Main session with the exact same ~67k history (< 90% hard threshold) stays untouched.
    let mut main_session = fork_session.clone();
    main_session.id = MAIN_SESSION_ID.into();
    main_session.kind = SessionKind::Main;
    let main_cut = mgr
        .assemble(&agent, &main_session, AssembleOptions::default())
        .unwrap();
    assert!(!main_cut.budget.emergency_trimmed);
    assert!(main_cut.budget.entries_tokens > 55_000);
}

#[test]
fn main_session_emergency_trim_preserves_unseen_parallel_reads_and_prevents_reread_oscillation() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let memory = MemoryStore::open(paths).unwrap();
    let mut policy = ContextPolicy::from_compact_policy(CompactPolicy {
        context_tokens: 12_000,
        soft_watermark_ratio: 0.50,
        keep_recent_entries: 6,
        min_compactable_entries: 4,
    });
    policy.hard_watermark_ratio = 0.80;
    let mgr = ContextManager::with_policy(
        memory,
        CapabilityRegistry::new(tmp.path().join("caps")),
        policy,
        tmp.path(),
    );

    let mut agent = AgentConfig::default_hub();
    agent.id = "coder".into();
    agent.is_hub = false;
    let mut session = HotSession::new_main("coder");
    session.id = "chat-tight".into();
    session
        .entries
        .push(entry(1, MessageRole::User, "Fix multi-file bug in pkg"));

    let read_payload = |path: &str, marker: &str, repeat_n: usize| {
        serde_json::json!({
            "ok": true,
            "kind": "text",
            "path": path,
            "start_line": 1,
            "end_line": 120,
            "truncated": false,
            "content": format!("{marker}\n{}", "def item(): return 1\n".repeat(repeat_n)),
        })
        .to_string()
    };

    // Round 1: noisy bash output + read a.py.
    let mut a1 = entry(2, MessageRole::Assistant, "Inspect initial failure");
    a1.tool_calls = vec![
        ToolCall {
            id: "r1-bash".into(),
            name: "bash".into(),
            arguments: serde_json::json!({ "command": "pytest -q" }),
        },
        ToolCall {
            id: "r1-read-a".into(),
            name: "read".into(),
            arguments: serde_json::json!({ "path": "pkg/a.py" }),
        },
    ];
    let mut t1_bash = entry(
        3,
        MessageRole::Tool,
        serde_json::json!({
            "ok": false,
            "exit_code": 1,
            "stdout": format!("R1_BASH_NOISE_BODY\n{}", "verbose trace line\n".repeat(520)),
            "stderr": "",
        })
        .to_string(),
    );
    t1_bash.tool_call_id = Some("r1-bash".into());
    t1_bash.tool_name = Some("bash".into());

    let mut t1_read_a = entry(
        4,
        MessageRole::Tool,
        read_payload("/repo/pkg/a.py", "A_SEEN_READ_MARKER", 420),
    );
    t1_read_a.tool_call_id = Some("r1-read-a".into());
    t1_read_a.tool_name = Some("read".into());
    t1_read_a.tool_path = Some("/repo/pkg/a.py".into());
    session.entries.extend([a1, t1_bash, t1_read_a]);

    // Round 2: 3 parallel unseen reads pushing total over the 12K hard threshold.
    let mut a2 = entry(5, MessageRole::Assistant, "Batch read b, c, d");
    for (cid, p) in [
        ("r2-b", "pkg/b.py"),
        ("r2-c", "pkg/c.py"),
        ("r2-d", "pkg/d.py"),
    ] {
        a2.tool_calls.push(ToolCall {
            id: cid.into(),
            name: "read".into(),
            arguments: serde_json::json!({ "path": p }),
        });
    }
    let mut t2_b = entry(
        6,
        MessageRole::Tool,
        read_payload("/repo/pkg/b.py", "B_UNSEEN_MARKER", 300),
    );
    t2_b.tool_call_id = Some("r2-b".into());
    t2_b.tool_name = Some("read".into());
    t2_b.tool_path = Some("/repo/pkg/b.py".into());

    let mut t2_c = entry(
        7,
        MessageRole::Tool,
        read_payload("/repo/pkg/c.py", "C_UNSEEN_MARKER", 300),
    );
    t2_c.tool_call_id = Some("r2-c".into());
    t2_c.tool_name = Some("read".into());
    t2_c.tool_path = Some("/repo/pkg/c.py".into());

    let mut t2_d = entry(
        8,
        MessageRole::Tool,
        read_payload("/repo/pkg/d.py", "D_UNSEEN_MARKER", 300),
    );
    t2_d.tool_call_id = Some("r2-d".into());
    t2_d.tool_name = Some("read".into());
    t2_d.tool_path = Some("/repo/pkg/d.py".into());
    session.entries.extend([a2, t2_b, t2_c, t2_d]);

    let cut1 = mgr
        .assemble(&agent, &session, AssembleOptions::default())
        .unwrap();
    assert!(
        cut1.budget.emergency_trimmed,
        "expected emergency trim on 12K tight window"
    );
    let anchor1 = cut1.emergency_anchor.expect("anchor must be installed");
    let joined1: String = cut1
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined1.contains("B_UNSEEN_MARKER"),
        "unseen read b.py must stay verbatim"
    );
    assert!(
        joined1.contains("C_UNSEEN_MARKER"),
        "unseen read c.py must stay verbatim"
    );
    assert!(
        joined1.contains("D_UNSEEN_MARKER"),
        "unseen read d.py must stay verbatim"
    );
    assert!(
        !joined1.contains("R1_BASH_NOISE_BODY"),
        "older Round 1 bash noise must be folded or checkpointed"
    );

    // Round 3: append edit and verify frozen prefix stays 100% byte-identical.
    let mut a3 = entry(9, MessageRole::Assistant, "Edit pkg/b.py");
    a3.tool_calls.push(ToolCall {
        id: "r3-edit-b".into(),
        name: "edit".into(),
        arguments: serde_json::json!({ "path": "pkg/b.py" }),
    });
    let mut t3 = entry(
        10,
        MessageRole::Tool,
        r#"{"ok":true,"path":"/repo/pkg/b.py"}"#,
    );
    t3.tool_call_id = Some("r3-edit-b".into());
    t3.tool_name = Some("edit".into());
    t3.tool_path = Some("/repo/pkg/b.py".into());
    session.entries.extend([a3, t3]);

    let cut2 = mgr
        .assemble(
            &agent,
            &session,
            AssembleOptions {
                emergency_anchor: Some(anchor1),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(cut2.emergency_anchor, Some(anchor1));
    assert_eq!(
        cut2.messages[..cut1.messages.len()],
        cut1.messages[..],
        "frozen prefix + prior tail must stay byte-identical across subsequent Main rounds"
    );
}

/// B3 (KV-cache prefix invariance): with a resident extension tool provider + MCP server +
/// saved credentials, every `activate_tools` step must keep `after[..before.len()]` structurally
/// identical (full `ToolDefinition` equality, not just names) and only append at the tail.
mod kv_prefix_invariance_tests {
    use super::*;
    use crate::domain::credential::{CredentialStore, UpsertCredentialRequest};
    use crate::llm::ToolDefinition;
    use crate::runtime::extensions::{ExtensionRegistry, ToolContext, ToolProvider};
    use crate::runtime::tools::ToolExecutionOutput;
    use serde_json::json;
    use serde_json::Value;
    use std::sync::Arc;

    struct ResidentExtTools;
    #[async_trait::async_trait]
    impl ToolProvider for ResidentExtTools {
        fn id(&self) -> &str {
            "resident-ext-test"
        }
        fn tool_activation_policy(
            &self,
            name: &str,
            agent: &AgentConfig,
            _session: &HotSession,
        ) -> Option<crate::runtime::extensions::ToolActivationPolicy> {
            use crate::runtime::extensions::ToolActivationPolicy;
            match name {
                "resident_custom_tool" => Some(ToolActivationPolicy::Resident),
                "experience_write" | "experience_recall" => {
                    Some(ToolActivationPolicy::DeferredGroup {
                        group: "memory",
                        network_gated: false,
                    })
                }
                "browser_control" => Some(ToolActivationPolicy::DeferredGroup {
                    group: "browser",
                    network_gated: true,
                }),
                "ask_choice" | "notify_user" => {
                    if agent.is_hub {
                        Some(ToolActivationPolicy::Resident)
                    } else {
                        Some(ToolActivationPolicy::DeferredGroup {
                            group: "orchestration",
                            network_gated: false,
                        })
                    }
                }
                _ => None,
            }
        }
        async fn execute(
            &self,
            _ctx: &ToolContext,
            _name: &str,
            _arguments: &Value,
        ) -> Option<ToolExecutionOutput> {
            None
        }
        fn tools_for_session(
            &self,
            _agent: &AgentConfig,
            _kind: SessionKind,
        ) -> Vec<ToolDefinition> {
            vec![
                ToolDefinition {
                    name: "resident_custom_tool".into(),
                    description: "Resident extension tool that must never shift.".into(),
                    parameters: json!({"type":"object","properties":{"x":{"type":"string"}}}),
                },
                ToolDefinition {
                    name: "experience_write".into(),
                    description: "ext experience_write".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
                ToolDefinition {
                    name: "experience_recall".into(),
                    description: "ext experience_recall".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
                ToolDefinition {
                    name: "browser_control".into(),
                    description: "ext browser_control".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
                ToolDefinition {
                    name: "ask_choice".into(),
                    description: "ext ask_choice".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
                ToolDefinition {
                    name: "notify_user".into(),
                    description: "ext notify_user".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
            ]
        }
    }

    fn names(defs: &[ToolDefinition]) -> Vec<String> {
        defs.iter().map(|t| t.name.clone()).collect()
    }

    #[test]
    fn activate_tools_steps_keep_full_tool_prefix_structurally_identical() {
        let tmp = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
        let memory = MemoryStore::open(paths.clone()).unwrap();

        // Resident MCP server fixture -> `mcp_call` is a Round-0 fixture in the prefix.
        std::fs::create_dir_all(paths.data_dir().join("hub")).unwrap();
        std::fs::write(
            paths.data_dir().join("hub").join("mcp_servers.json"),
            // `list_mcp_servers` deserializes a BTreeMap keyed by server id.
            serde_json::to_string(&serde_json::json!({
                "fixture-mcp": {
                    "id": "fixture-mcp",
                    "transport": "stdio",
                    "description": "fixture",
                    "args": Vec::<String>::new(),
                    "env_keys": Vec::<String>::new(),
                    "enabled": true,
                    "updated_at": Utc::now()
                }
            }))
            .unwrap(),
        )
        .unwrap();

        // Saved credential -> `credential` group + bash `credentials` prop are Round-0 fixtures.
        let creds = CredentialStore::open_in_memory().unwrap();
        creds
            .upsert(UpsertCredentialRequest {
                id: "fixture-cred".into(),
                name: Some("Fixture".into()),
                secrets: Some(
                    [("token".to_string(), "x".to_string())]
                        .into_iter()
                        .collect(),
                ),
                ..Default::default()
            })
            .unwrap();

        let cap_root = tmp.path().join("caps");
        std::fs::create_dir_all(cap_root.join("plugins/coding")).unwrap();
        std::fs::write(
            cap_root.join("plugins/coding/PLUGIN.yaml"),
            "id: coding\nname: Coding\nversion: 1.0.0\n",
        )
        .unwrap();
        std::fs::write(cap_root.join("plugins/coding/PROMPT.md"), "CODING").unwrap();
        std::fs::write(
            cap_root.join("plugins/coding/SKILL.md"),
            "---\nname: coding\ndescription: x\n---\nX\n",
        )
        .unwrap();

        let extensions = ExtensionRegistry::new();
        extensions.register_tool_provider(Arc::new(ResidentExtTools));
        let mgr = ContextManager::new(
            memory,
            CapabilityRegistry::new(&cap_root),
            CompactPolicy::default(),
            tmp.path(),
        )
        .with_extensions(extensions)
        .with_credentials(creds);

        let mut agent = AgentConfig::default_hub();
        agent.is_hub = false;
        agent.plugins = vec!["coding".into()];
        agent.category = "engineering".into();
        let mut session = HotSession::new_main("kv-prefix-agent");
        session.entries.push(entry(1, MessageRole::User, "go"));

        let assemble = |s: &HotSession| {
            mgr.assemble(
                &agent,
                s,
                AssembleOptions {
                    allow_fork: true,
                    tool_surface_override: Some(ToolSurfaceMode::Lean),
                    ..Default::default()
                },
            )
            .unwrap()
            .tools
        };

        let before = assemble(&session);
        let n0 = before.len();
        let pos = |defs: &[ToolDefinition], n: &str| {
            defs.iter().position(|t| t.name == n).unwrap_or(usize::MAX)
        };
        assert!(
            pos(&before, "mcp_call") < usize::MAX,
            "fixture MCP must mount mcp_call at Round 0"
        );
        assert!(
            pos(&before, "resident_custom_tool") < usize::MAX,
            "resident ext tool must be mounted at Round 0"
        );
        assert!(
            pos(&before, "credential") < usize::MAX,
            "saved creds must mount credential at Round 0"
        );
        let builtin_after_mcp: Vec<String> = before[pos(&before, "mcp_call") + 1..]
            .iter()
            .map(|t| t.name.clone())
            .filter(|n| n != "resident_custom_tool")
            .collect();
        assert!(
            builtin_after_mcp.is_empty(),
            "mcp_call must be the last built-in; only resident extension tools may follow: {:?}",
            names(&before)
        );
        assert!(
            pos(&before, "resident_custom_tool") > pos(&before, "mcp_call"),
            "resident extension tools are Round-0 fixtures placed after mcp_call: {:?}",
            names(&before)
        );

        // Step 1: activate web -> web tools append AFTER mcp_call + resident ext tools.
        session.activated_tool_groups.push("web".into());
        let after_web = assemble(&session);
        assert_eq!(&after_web[..n0], &before[..], "step web: prefix shifted");
        assert!(
            pos(&after_web, "web_search") > pos(&before, "resident_custom_tool"),
            "web tools must land after resident ext tools"
        );

        // Step 2: activate memory -> memory tools + experience_* ext tools append at tail.
        let n1 = after_web.len();
        session.activated_tool_groups.push("memory".into());
        let after_mem = assemble(&session);
        assert_eq!(
            &after_mem[..n1],
            &after_web[..],
            "step memory: prefix shifted"
        );
        assert!(
            after_mem[n1..].iter().any(|t| t.name == "memory_recall"),
            "memory group must append"
        );
        assert!(
            after_mem[n1..].iter().any(|t| t.name == "experience_write"),
            "experience_write ext must append with memory"
        );

        // Step 3: re-activate credential (already baseline) -> nothing changes at all.
        let n2 = after_mem.len();
        session.activated_tool_groups.push("CREDENTIAL".into());
        let after_cred = assemble(&session);
        assert_eq!(
            &after_cred[..n2],
            &after_mem[..],
            "step credential: prefix shifted"
        );
        assert_eq!(
            after_cred.len(),
            n2,
            "re-activating a baseline group must not append duplicates: {:?} -> {:?}",
            names(&after_mem),
            names(&after_cred)
        );
    }

    struct GroupExtFixture;
    #[async_trait::async_trait]
    impl ToolProvider for GroupExtFixture {
        fn id(&self) -> &str {
            "group-ext-fixture"
        }
        fn tool_activation_policy(
            &self,
            name: &str,
            _agent: &AgentConfig,
            session: &HotSession,
        ) -> Option<crate::runtime::extensions::ToolActivationPolicy> {
            use crate::runtime::extensions::ToolActivationPolicy;
            if !name.starts_with("group_") {
                return None;
            }
            let in_group = session.id.starts_with("group-")
                || session
                    .parent_session_id
                    .as_deref()
                    .is_some_and(|p| p.starts_with("group-"));
            if in_group
                && matches!(
                    name,
                    "group_members"
                        | "group_read_events"
                        | "group_search_messages"
                        | "group_upload_file"
                        | "group_skip_reply"
                )
            {
                Some(ToolActivationPolicy::Resident)
            } else {
                Some(ToolActivationPolicy::DeferredGroup {
                    group: "group",
                    network_gated: false,
                })
            }
        }
        async fn execute(
            &self,
            _ctx: &ToolContext,
            _name: &str,
            _arguments: &Value,
        ) -> Option<ToolExecutionOutput> {
            None
        }
        fn tools_for_session(
            &self,
            _agent: &AgentConfig,
            _kind: SessionKind,
        ) -> Vec<ToolDefinition> {
            vec![
                ToolDefinition {
                    name: "group_members".into(),
                    description: "members".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
                ToolDefinition {
                    name: "group_read_events".into(),
                    description: "read".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
                ToolDefinition {
                    name: "group_search_messages".into(),
                    description: "search".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
                ToolDefinition {
                    name: "group_upload_file".into(),
                    description: "upload".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
                ToolDefinition {
                    name: "group_skip_reply".into(),
                    description: "skip".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
                ToolDefinition {
                    name: "group_list".into(),
                    description: "list".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
                ToolDefinition {
                    name: "group_task_create".into(),
                    description: "task".into(),
                    parameters: json!({"type":"object","properties":{}}),
                },
            ]
        }
    }

    struct GroupHookFixture;
    #[async_trait::async_trait]
    impl crate::runtime::extensions::RuntimeHook for GroupHookFixture {
        fn id(&self) -> &str {
            "group-hook-fixture"
        }
        fn extra_system_prompt_for_session(
            &self,
            _agent: &AgentConfig,
            _kind: SessionKind,
            session_id: &str,
        ) -> Option<String> {
            if session_id.starts_with("group-") {
                Some("GROUP_SESSION_PROMPT".into())
            } else {
                Some("ONE_V_ONE_GROUP_HINT".into())
            }
        }
    }

    #[test]
    fn group_tools_are_deferred_in_1v1_and_resident_in_group_windows_preserving_kv_prefix() {
        let tmp = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
        let memory = MemoryStore::open(paths).unwrap();
        let extensions = ExtensionRegistry::new();
        extensions.register_tool_provider(Arc::new(GroupExtFixture));
        extensions.register_hook(Arc::new(GroupHookFixture));

        let mgr = ContextManager::new(
            memory,
            CapabilityRegistry::new(tmp.path().join("caps")),
            CompactPolicy::default(),
            tmp.path(),
        )
        .with_extensions(extensions);

        let mut agent = AgentConfig::default_hub();
        agent.is_hub = false;
        agent.id = "coder".into();

        // 1. In 1v1 main session: all group tools are deferred until activate_tools(["group"]).
        let mut main_sess = HotSession::new_main(&agent.id);
        main_sess.entries.push(entry(1, MessageRole::User, "hi"));
        let main_r0 = mgr
            .assemble(
                &agent,
                &main_sess,
                AssembleOptions {
                    tool_surface_override: Some(ToolSurfaceMode::Lean),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(main_r0.tools.iter().any(|t| t.name == "activate_tools"));
        assert!(!main_r0.tools.iter().any(|t| t.name.starts_with("group_")));
        assert!(main_r0.messages[0].content.contains("ONE_V_ONE_GROUP_HINT"));
        assert!(!main_r0.messages[0].content.contains("GROUP_SESSION_PROMPT"));

        main_sess.activated_tool_groups.push("group".into());
        let main_r1 = mgr
            .assemble(
                &agent,
                &main_sess,
                AssembleOptions {
                    tool_surface_override: Some(ToolSurfaceMode::Lean),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(main_r1.tools[..main_r0.tools.len()], main_r0.tools[..]);
        let r1_names = names(&main_r1.tools);
        assert!(r1_names.contains(&"group_search_messages".to_owned()));
        assert!(r1_names.contains(&"group_list".to_owned()));

        // 2. In group session: core group tools are resident at Round 0, secondary ones deferred.
        let mut grp_sess = HotSession::new_main(&agent.id);
        grp_sess.id = "group-lgrp_abc".into();
        grp_sess.entries.push(entry(1, MessageRole::User, "hello"));
        let grp_r0 = mgr
            .assemble(
                &agent,
                &grp_sess,
                AssembleOptions {
                    tool_surface_override: Some(ToolSurfaceMode::Lean),
                    ..Default::default()
                },
            )
            .unwrap();
        let grp_r0_names = names(&grp_r0.tools);
        assert!(grp_r0_names.contains(&"group_members".to_owned()));
        assert!(grp_r0_names.contains(&"group_read_events".to_owned()));
        assert!(grp_r0_names.contains(&"group_search_messages".to_owned()));
        assert!(grp_r0_names.contains(&"group_upload_file".to_owned()));
        assert!(grp_r0_names.contains(&"group_skip_reply".to_owned()));
        assert!(!grp_r0_names.contains(&"group_list".to_owned()));
        assert!(!grp_r0_names.contains(&"group_task_create".to_owned()));
        assert!(grp_r0.messages[0].content.contains("GROUP_SESSION_PROMPT"));

        // Child fork from group window inherits resident tools too.
        let mut grp_fork = HotSession::new_main(&agent.id);
        grp_fork.id = "fork-grp-1".into();
        grp_fork.kind = SessionKind::Fork;
        grp_fork.parent_session_id = Some("group-lgrp_abc".into());
        let fork_r0 = mgr
            .assemble(&agent, &grp_fork, AssembleOptions::default())
            .unwrap();
        assert!(fork_r0
            .tools
            .iter()
            .any(|t| t.name == "group_search_messages"));

        grp_sess.activated_tool_groups.push("group".into());
        let grp_r1 = mgr
            .assemble(
                &agent,
                &grp_sess,
                AssembleOptions {
                    tool_surface_override: Some(ToolSurfaceMode::Lean),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(grp_r1.tools[..grp_r0.tools.len()], grp_r0.tools[..]);
        let tail_names: Vec<String> = grp_r1.tools[grp_r0.tools.len()..]
            .iter()
            .map(|t| t.name.clone())
            .collect();
        assert_eq!(tail_names, vec!["group_list", "group_task_create"]);
    }

    struct HubBrainMatrixExtTools;
    #[async_trait::async_trait]
    impl ToolProvider for HubBrainMatrixExtTools {
        fn id(&self) -> &str {
            "hub-brain-matrix-ext"
        }
        fn hub_tool_scope(&self, name: &str) -> Option<crate::runtime::extensions::HubToolScope> {
            use crate::runtime::extensions::HubToolScope;
            match name {
                "dispatch_work" | "hub_briefing" | "decision_resolve" => {
                    Some(HubToolScope::MAIN_DECISION | HubToolScope::OPS_BRAIN)
                }
                "hub_companion" => Some(
                    HubToolScope::MAIN_DECISION
                        | HubToolScope::OPS_BRAIN
                        | HubToolScope::FORK_ACTION,
                ),
                "ask_choice" => Some(
                    HubToolScope::MAIN_DECISION
                        | HubToolScope::OPS_BRAIN
                        | HubToolScope::FORK_GENERAL,
                ),
                "notify_user" => Some(HubToolScope::FORK_GENERAL),
                "hub_queue" => Some(HubToolScope::OPS_BRAIN | HubToolScope::GATEKEEPER),
                "directive_report"
                | "hub_decide_choice"
                | "hub_decide_approval"
                | "hub_escalate_to_user" => Some(HubToolScope::OPS_BRAIN | HubToolScope::GATEKEEPER),
                "hub_evolve" | "hub_fitness" | "hub_strategic_mind" | "hub_manage_autonomy" => {
                    Some(HubToolScope::OPS_BRAIN)
                }
                "hub_manage_experts" | "hub_manage_plugins" => Some(HubToolScope::FORK_FORGE),
                "hub_manage_schedules" => Some(HubToolScope::FORK_ACTION),
                "experience_recall" => Some(
                    HubToolScope::OPS_BRAIN
                        | HubToolScope::FORK_RESEARCH
                        | HubToolScope::FORK_GENERAL,
                ),
                "experience_write" => Some(HubToolScope::OPS_BRAIN | HubToolScope::FORK_GENERAL),
                "browser_control" => Some(HubToolScope::FORK_ACTION | HubToolScope::FORK_GENERAL),
                "hub_overview" => Some(HubToolScope::NONE),
                _ => None,
            }
        }
        fn tool_activation_policy(
            &self,
            name: &str,
            agent: &AgentConfig,
            _session: &HotSession,
        ) -> Option<crate::runtime::extensions::ToolActivationPolicy> {
            use crate::runtime::extensions::ToolActivationPolicy;
            match name {
                "browser_control" => Some(ToolActivationPolicy::DeferredGroup {
                    group: "browser",
                    network_gated: true,
                }),
                "experience_recall" | "experience_write" => {
                    Some(ToolActivationPolicy::DeferredGroup {
                        group: "memory",
                        network_gated: false,
                    })
                }
                "hub_companion"
                | "hub_queue"
                | "hub_evolve"
                | "hub_fitness"
                | "hub_strategic_mind"
                | "hub_manage_autonomy"
                | "hub_decide_choice"
                | "hub_decide_approval"
                | "hub_escalate_to_user" => Some(ToolActivationPolicy::DeferredGroup {
                    group: "hub_admin",
                    network_gated: false,
                }),
                "ask_choice" | "notify_user" => {
                    if agent.is_hub {
                        Some(ToolActivationPolicy::Resident)
                    } else {
                        Some(ToolActivationPolicy::DeferredGroup {
                            group: "orchestration",
                            network_gated: false,
                        })
                    }
                }
                _ => None,
            }
        }
        async fn execute(
            &self,
            _ctx: &ToolContext,
            _name: &str,
            _arguments: &Value,
        ) -> Option<ToolExecutionOutput> {
            None
        }
        fn tools_for_session(
            &self,
            _agent: &AgentConfig,
            _kind: SessionKind,
        ) -> Vec<ToolDefinition> {
            [
                "dispatch_work",
                "hub_briefing",
                "hub_companion",
                "decision_resolve",
                "directive_report",
                "hub_overview",
                "hub_queue",
                "hub_manage_experts",
                "hub_manage_plugins",
                "hub_manage_schedules",
                "hub_decide_choice",
                "hub_decide_approval",
                "hub_escalate_to_user",
                "hub_evolve",
                "hub_fitness",
                "hub_strategic_mind",
                "hub_manage_autonomy",
                "experience_recall",
                "experience_write",
                "browser_control",
                "ask_choice",
                "notify_user",
            ]
            .into_iter()
            .map(|n| ToolDefinition {
                name: n.to_owned(),
                description: format!("ext {n}"),
                parameters: json!({"type": "object", "properties": {}}),
            })
            .collect()
        }
    }

    fn setup_hub_matrix_context(
        tmp: &tempfile::TempDir,
        mode: crate::runtime::RuntimeMode,
    ) -> ContextManager {
        let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
        let memory = MemoryStore::open(paths.clone()).unwrap();
        std::fs::create_dir_all(paths.data_dir().join("hub")).unwrap();
        std::fs::write(
            paths.data_dir().join("hub").join("mcp_servers.json"),
            serde_json::to_string(&serde_json::json!({
                "device-mcp": {
                    "id": "device-mcp",
                    "transport": "stdio",
                    "description": "device mcp fixture",
                    "args": Vec::<String>::new(),
                    "env_keys": Vec::<String>::new(),
                    "enabled": true,
                    "updated_at": Utc::now()
                }
            }))
            .unwrap(),
        )
        .unwrap();
        struct HubBackgroundPlaneHook;
        #[async_trait::async_trait]
        impl crate::runtime::extensions::RuntimeHook for HubBackgroundPlaneHook {
            fn id(&self) -> &str {
                "hub-bg-plane-test-hook"
            }
            fn session_plane_override(
                &self,
                agent: &AgentConfig,
                session: &HotSession,
            ) -> Option<crate::runtime::extensions::SessionPlaneOverride> {
                use crate::runtime::extensions::SessionPlaneOverride;
                if !agent.is_hub || session.kind != SessionKind::Background {
                    return None;
                }
                if matches!(
                    session.capability.as_deref().map(str::trim),
                    Some("companion_compose" | "hub_evolution")
                ) || session.id.starts_with("bg-companion-")
                    || session.id.starts_with("bg-evolve-")
                {
                    return Some(SessionPlaneOverride::ZeroTools);
                }
                if session
                    .capability
                    .as_deref()
                    .is_some_and(|c| c.trim() == "hub_gatekeeper")
                    || session.id.starts_with("bg-gatekeeper-")
                {
                    return Some(SessionPlaneOverride::Gatekeeper);
                }
                None
            }
        }

        let creds = CredentialStore::open_in_memory().unwrap();
        let extensions = ExtensionRegistry::new();
        extensions.register_tool_provider(Arc::new(HubBrainMatrixExtTools));
        extensions.register_hook(Arc::new(HubBackgroundPlaneHook));
        ContextManager::new(
            memory,
            CapabilityRegistry::new(tmp.path().join("caps")),
            CompactPolicy::default(),
            tmp.path(),
        )
        .with_extensions(extensions)
        .with_credentials(creds)
        .with_runtime_mode_handle(Arc::new(std::sync::RwLock::new(mode)))
    }

    #[test]
    fn consumer_app_hub_main_exposes_decision_only_tools_and_decision_prompt() {
        let tmp = tempdir().unwrap();
        let mgr = setup_hub_matrix_context(&tmp, crate::runtime::RuntimeMode::ConsumerApp);
        let hub = AgentConfig::default_hub();
        let mut main_sess = HotSession::new_main(HUB_AGENT_ID);
        main_sess.entries.push(entry(1, MessageRole::User, "hi"));

        let assembled = mgr
            .assemble(
                &hub,
                &main_sess,
                AssembleOptions {
                    allow_fork: true,
                    tool_surface_override: Some(ToolSurfaceMode::Full),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut actual = names(&assembled.tools);
        actual.sort();
        assert_eq!(
            actual,
            vec![
                "ask_choice",
                "decision_resolve",
                "dispatch_work",
                "hub_briefing",
                "hub_companion",
                "memory_recall",
                "shared_memory",
            ],
            "Single-Brain v5 ConsumerApp Front Desk must expose ONLY the 7 ultra-thin reception tools"
        );

        let mut bridge_names: Vec<String> = mgr
            .acp_bridge_tool_definitions(&hub, &main_sess, true)
            .into_iter()
            .map(|t| t.name)
            .collect();
        bridge_names.sort();
        assert_eq!(bridge_names, actual);

        let sys_prompt = &assembled.messages[0].content;
        assert!(sys_prompt.contains("极速前台接待窗"));
        assert!(sys_prompt.contains("brain-ops"));
        assert!(sys_prompt.contains("dispatch_work"));
        assert!(!sys_prompt.contains("hub_manage_projects"));

        // Standalone Hub main keeps full management tools intact.
        let standalone_mgr = setup_hub_matrix_context(&tmp, crate::runtime::RuntimeMode::Standalone);
        let standalone_tools = standalone_mgr.session_tool_definitions(&hub, &main_sess, true);
        let standalone_names = names(&standalone_tools);
        assert!(standalone_names.contains(&"hub_orchestrate".to_owned()));
        assert!(standalone_names.contains(&"read".to_owned()));
    }

    #[test]
    fn ops_brain_and_hub_fork_roles_enforce_scoped_tool_surfaces() {
        use crate::domain::{HubForkRole, BRAIN_OPS_SESSION_ID};
        let tmp = tempdir().unwrap();
        let mgr = setup_hub_matrix_context(&tmp, crate::runtime::RuntimeMode::ConsumerApp);
        let hub = AgentConfig::default_hub();

        let assert_sess_surface = |mut sess: HotSession, expected: &[&str], forbidden: &[&str]| {
            let sid = sess.id.clone();
            sess.entries.push(entry(1, MessageRole::User, "go"));
            let api_names = names(&mgr.session_tool_definitions(&hub, &sess, true));
            let bridge_names = names(&mgr.acp_bridge_tool_definitions(&hub, &sess, true));
            assert_eq!(api_names, bridge_names, "{sid} API/ACP tool surfaces must match");
            for exp in expected {
                assert!(
                    api_names.contains(&(*exp).to_owned()),
                    "{sid} missing `{exp}` in {api_names:?}"
                );
            }
            for forb in forbidden {
                assert!(
                    !api_names.contains(&(*forb).to_owned()),
                    "{sid} must not expose `{forb}` in {api_names:?}"
                );
            }
        };

        // Single True Brain (`brain-ops`) & concurrent `bg-live-*` under Lean default surface:
        // keep only lean high-frequency core tools + `activate_tools` at Round 0, deferring
        // low-frequency governance/autonomy tools (`hub_admin`) and KB/experience tools (`memory`)
        // strictly at the tail with byte-identical KV prefix invariance; ACP bridge (Full surface)
        // still exposes the complete authorized OPS_BRAIN universe without `activate_tools`.
        let mut ops_sess = HotSession::new_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID);
        ops_sess.entries.push(entry(1, MessageRole::User, "go"));
        let ops_r0 = mgr.session_tool_definitions(&hub, &ops_sess, true);
        let ops_r0_names = names(&ops_r0);
        for exp in [
            "read",
            "glob",
            "grep",
            "symbols",
            "codemode",
            "web_search",
            "web_fetch",
            "shared_memory",
            "memory_recall",
            "memory_write",
            "schedule",
            "activate_tools",
            "mcp_call",
            "dispatch_work",
            "hub_briefing",
            "decision_resolve",
            "ask_choice",
            "directive_report",
        ] {
            assert!(
                ops_r0_names.contains(&exp.to_owned()),
                "brain-ops Round-0 Lean missing `{exp}` in {ops_r0_names:?}"
            );
        }
        for deferred_or_forbidden in [
            "bash",
            "write",
            "edit",
            "apply_patch",
            "pty",
            "session_open",
            "session_status",
            "session_close",
            "hub_orchestrate",
            "agent_foundry",
            "capability_forge",
            "workbench_browser",
            "hub_companion",
            "hub_queue",
            "hub_evolve",
            "hub_fitness",
            "hub_strategic_mind",
            "hub_manage_autonomy",
            "hub_decide_choice",
            "hub_decide_approval",
            "hub_escalate_to_user",
            "hub_patrol_sessions",
            "experience_recall",
            "experience_write",
        ] {
            assert!(
                !ops_r0_names.contains(&deferred_or_forbidden.to_owned()),
                "brain-ops Round-0 Lean must not eagerly expose `{deferred_or_forbidden}` in {ops_r0_names:?}"
            );
        }

        // Activating `hub_admin` and `memory` strictly appends at the tail (byte-identical KV prefix).
        let mut ops_activated = ops_sess.clone();
        ops_activated.activated_tool_groups = vec!["hub_admin".into(), "memory".into()];
        let ops_after = mgr.session_tool_definitions(&hub, &ops_activated, true);
        assert_eq!(
            &ops_after[..ops_r0.len()],
            &ops_r0[..],
            "activating `hub_admin`/`memory` on Hub brain-ops must preserve Round-0 tool prefix byte-for-byte"
        );
        let ops_after_names = names(&ops_after);
        for activated_exp in [
            "hub_companion",
            "hub_queue",
            "hub_evolve",
            "hub_fitness",
            "hub_strategic_mind",
            "hub_manage_autonomy",
            "hub_decide_choice",
            "hub_decide_approval",
            "hub_escalate_to_user",
            "hub_patrol_sessions",
            "experience_recall",
            "experience_write",
        ] {
            assert!(
                ops_after_names.contains(&activated_exp.to_owned()),
                "brain-ops after activate_tools missing `{activated_exp}` in {ops_after_names:?}"
            );
        }
        // Concurrent `bg-live-*` must match `brain-ops` tool definitions byte-for-byte.
        let mut live_branch = ops_activated.clone();
        live_branch.id = "bg-live-deadbeef".into();
        let live_tools = mgr.session_tool_definitions(&hub, &live_branch, true);
        assert_eq!(
            live_tools, ops_after,
            "Hub bg-live-* must share byte-identical tool prefix with brain-ops for KV cache hits"
        );

        // ACP bridge catalog (Full surface) still advertises all authorized OPS_BRAIN tools.
        let ops_bridge_names = names(&mgr.acp_bridge_tool_definitions(&hub, &ops_sess, true));
        for exp in [
            "read",
            "glob",
            "grep",
            "symbols",
            "codemode",
            "web_search",
            "web_fetch",
            "shared_memory",
            "memory_recall",
            "memory_write",
            "schedule",
            "experience_recall",
            "experience_write",
            "mcp_call",
            "dispatch_work",
            "hub_briefing",
            "hub_companion",
            "decision_resolve",
            "ask_choice",
            "hub_decide_choice",
            "hub_decide_approval",
            "hub_escalate_to_user",
            "hub_evolve",
            "hub_fitness",
            "hub_strategic_mind",
            "hub_manage_autonomy",
            "hub_patrol_sessions",
            "hub_queue",
            "directive_report",
        ] {
            assert!(
                ops_bridge_names.contains(&exp.to_owned()),
                "brain-ops ACP bridge missing `{exp}` in {ops_bridge_names:?}"
            );
        }
        for forb in [
            "bash",
            "write",
            "edit",
            "apply_patch",
            "pty",
            "session_open",
            "session_status",
            "session_close",
            "hub_orchestrate",
            "agent_foundry",
            "capability_forge",
            "workbench_browser",
            "activate_tools",
        ] {
            assert!(
                !ops_bridge_names.contains(&forb.to_owned()),
                "brain-ops ACP bridge must not expose `{forb}`"
            );
        }

        let make_hub_fork = |role: HubForkRole| {
            let mut fork = HotSession::new_main(HUB_AGENT_ID);
            fork.id = format!("fork-{}", role.as_str());
            fork.kind = SessionKind::Fork;
            fork.parent_session_id = Some("main".into());
            fork.capability = Some(role.capability_tag());
            fork
        };

        assert_sess_surface(
            make_hub_fork(HubForkRole::Research),
            &[
                "read",
                "glob",
                "grep",
                "symbols",
                "web_search",
                "web_fetch",
                "memory_recall",
                "experience_recall",
                "shared_memory",
                "branch_merge",
                "session_done",
            ],
            &[
                "write",
                "edit",
                "apply_patch",
                "bash",
                "pty",
                "memory_write",
                "hub_queue",
                "hub_orchestrate",
                "browser_control",
                "mcp_call",
                "activate_tools",
            ],
        );

        assert_sess_surface(
            make_hub_fork(HubForkRole::Action),
            &[
                "read",
                "glob",
                "grep",
                "symbols",
                "write",
                "edit",
                "apply_patch",
                "bash",
                "pty",
                "workbench_browser",
                "browser_control",
                "mcp_call",
                "credential",
                "schedule",
                "hub_manage_schedules",
                "shared_memory",
                "branch_merge",
                "session_done",
            ],
            &[
                "hub_queue",
                "hub_orchestrate",
                "agent_foundry",
                "capability_forge",
                "hub_evolve",
                "web_search",
                "memory_write",
            ],
        );

        assert_sess_surface(
            make_hub_fork(HubForkRole::Forge),
            &[
                "read",
                "glob",
                "grep",
                "symbols",
                "agent_foundry",
                "capability_registry",
                "capability_forge",
                "hub_manage_plugins",
                "hub_manage_experts",
                "web_search",
                "web_fetch",
                "credential",
                "mcp_call",
                "shared_memory",
                "branch_merge",
                "session_done",
            ],
            &[
                "write",
                "edit",
                "apply_patch",
                "bash",
                "pty",
                "hub_queue",
                "hub_orchestrate",
                "hub_evolve",
                "browser_control",
                "schedule",
                "activate_tools",
            ],
        );

        let make_hub_bg = |sid: &str, cap: &str| {
            let mut s = HotSession::new_main(HUB_AGENT_ID);
            s.id = sid.to_owned();
            s.kind = SessionKind::Background;
            s.capability = Some(cap.to_owned());
            s.background = true;
            s
        };

        // Zero-tool hub background windows (`bg-companion-*` and `bg-evolve-*`) MUST receive
        // zero tool definitions so untrusted digest/chat text cannot trigger control-plane tools.
        for (sid, cap) in [
            ("bg-companion-12345678", "companion_compose"),
            ("bg-evolve-proposer-12345678", "hub_evolution"),
            ("bg-evolve-guardian-12345678", "hub_evolution"),
        ] {
            let bg = make_hub_bg(sid, cap);
            let bg_tools = mgr.session_tool_definitions(&hub, &bg, true);
            let bridge_tools = mgr.acp_bridge_tool_definitions(&hub, &bg, true);
            assert!(
                bg_tools.is_empty() && bridge_tools.is_empty(),
                "expected zero tools for `{sid}` (`{cap}`), got api={:?} acp={:?}",
                bg_tools.iter().map(|t| &t.name).collect::<Vec<_>>(),
                bridge_tools.iter().map(|t| &t.name).collect::<Vec<_>>()
            );
        }

        // Ephemeral `bg-gatekeeper-*` windows must remain strictly confined to gatekeeper/ops
        // inspection tools and never escalate to forging, autonomy mutation, or write tools.
        assert_sess_surface(
            make_hub_bg("bg-gatekeeper-approval-abcd1234", "hub_gatekeeper"),
            &[
                "read",
                "glob",
                "grep",
                "symbols",
                "bash",
                "shared_memory",
                "hub_decide_choice",
                "hub_decide_approval",
                "hub_escalate_to_user",
                "hub_patrol_sessions",
                "hub_queue",
                "directive_report",
            ],
            &[
                "write",
                "edit",
                "apply_patch",
                "agent_foundry",
                "capability_forge",
                "capability_registry",
                "hub_manage_autonomy",
                "hub_manage_experts",
                "hub_manage_plugins",
                "hub_evolve",
                "web_search",
                "memory_write",
                "activate_tools",
            ],
        );
    }

    #[test]
    fn declarative_hub_tool_scope_governs_custom_tools_without_core_hardcoding() {
        use crate::domain::{HubForkRole, BRAIN_OPS_SESSION_ID};
        use crate::llm::ToolDefinition;
        use crate::runtime::extensions::{HubToolScope, ToolContext, ToolProvider};
        use crate::runtime::tools::ToolExecutionOutput;
        use async_trait::async_trait;

        struct ScopedCustomProvider;

        #[async_trait]
        impl ToolProvider for ScopedCustomProvider {
            fn id(&self) -> &str {
                "test_scoped_custom"
            }

            fn tools_for_session(&self, agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
                if !agent.is_hub || matches!(kind, SessionKind::Compact | SessionKind::Review) {
                    return Vec::new();
                }
                vec![
                    ToolDefinition {
                        name: "custom_hub_telemetry".into(),
                        description: "Custom main + ops telemetry tool".into(),
                        parameters: serde_json::json!({ "type": "object", "properties": {} }),
                    },
                    ToolDefinition {
                        name: "hub_unlisted_secret_admin".into(),
                        description: "Undeclared hub-prefixed admin tool".into(),
                        parameters: serde_json::json!({ "type": "object", "properties": {} }),
                    },
                ]
            }

            fn hub_tool_scope(&self, name: &str) -> Option<HubToolScope> {
                match name {
                    "custom_hub_telemetry" => {
                        Some(HubToolScope::MAIN_DECISION | HubToolScope::OPS_BRAIN)
                    }
                    _ => None,
                }
            }

            async fn execute(
                &self,
                _ctx: &ToolContext,
                _name: &str,
                _arguments: &serde_json::Value,
            ) -> Option<ToolExecutionOutput> {
                None
            }
        }

        let tmp = tempdir().unwrap();
        let mgr = setup_hub_matrix_context(&tmp, crate::runtime::RuntimeMode::ConsumerApp);
        mgr.extensions.register_tool_provider(Arc::new(ScopedCustomProvider));
        let hub = AgentConfig::default_hub();

        let has_tool = |sess: &HotSession, tool: &str| {
            mgr.session_tool_definitions(&hub, sess, true)
                .iter()
                .any(|t| t.name == tool)
        };

        let main = HotSession::new_main(HUB_AGENT_ID);
        assert!(has_tool(&main, "custom_hub_telemetry"));
        assert!(!has_tool(&main, "hub_unlisted_secret_admin"));

        let mut ops = HotSession::new_main(HUB_AGENT_ID);
        ops.id = BRAIN_OPS_SESSION_ID.into();
        ops.kind = SessionKind::Background;
        assert!(has_tool(&ops, "custom_hub_telemetry"));
        assert!(!has_tool(&ops, "hub_unlisted_secret_admin"));

        let mut general_fork = HotSession::new_main(HUB_AGENT_ID);
        general_fork.id = "fork-general-test".into();
        general_fork.kind = SessionKind::Fork;
        general_fork.parent_session_id = Some("main".into());
        general_fork.capability = Some(HubForkRole::General.capability_tag());
        assert!(
            !has_tool(&general_fork, "custom_hub_telemetry"),
            "declarative scope without FORK_GENERAL must block general forks"
        );
        assert!(
            !has_tool(&general_fork, "hub_unlisted_secret_admin"),
            "undeclared hub_* tools must NEVER leak into general forks"
        );

        let mut gatekeeper_bg = HotSession::new_main(HUB_AGENT_ID);
        gatekeeper_bg.id = "bg-gatekeeper-test".into();
        gatekeeper_bg.kind = SessionKind::Background;
        gatekeeper_bg.capability = Some("hub_gatekeeper".into());
        assert!(!has_tool(&gatekeeper_bg, "custom_hub_telemetry"));
    }

    #[test]
    fn device_control_group_activates_at_tail_and_respects_hub_scopes() {
        use crate::domain::HubForkRole;
        use crate::llm::ToolDefinition;
        use crate::runtime::extensions::{HubToolScope, ToolContext, ToolProvider};
        use crate::runtime::tools::ToolExecutionOutput;
        use async_trait::async_trait;

        struct MockDeviceControlProvider;

        #[async_trait]
        impl ToolProvider for MockDeviceControlProvider {
            fn id(&self) -> &str {
                "mock-device-control"
            }

            fn tools_for_session(
                &self,
                _agent: &AgentConfig,
                kind: SessionKind,
            ) -> Vec<ToolDefinition> {
                if !matches!(kind, SessionKind::Main | SessionKind::Fork) {
                    return Vec::new();
                }
                vec![ToolDefinition {
                    name: "device_control".into(),
                    description: "Native device control".into(),
                    parameters: serde_json::json!({ "type": "object", "properties": {} }),
                }]
            }

            fn hub_tool_scope(&self, name: &str) -> Option<HubToolScope> {
                (name == "device_control")
                    .then_some(HubToolScope::FORK_ACTION | HubToolScope::FORK_GENERAL)
            }

            fn tool_activation_policy(
                &self,
                name: &str,
                _agent: &AgentConfig,
                _session: &HotSession,
            ) -> Option<crate::runtime::extensions::ToolActivationPolicy> {
                (name == "device_control").then_some(
                    crate::runtime::extensions::ToolActivationPolicy::DeferredGroup {
                        group: "device",
                        network_gated: false,
                    },
                )
            }

            async fn execute(
                &self,
                _ctx: &ToolContext,
                _name: &str,
                _arguments: &serde_json::Value,
            ) -> Option<ToolExecutionOutput> {
                None
            }
        }

        let tmp = tempdir().unwrap();
        let mgr = setup_hub_matrix_context(&tmp, crate::runtime::RuntimeMode::ConsumerApp);
        mgr.extensions
            .register_tool_provider(Arc::new(MockDeviceControlProvider));

        // 1. Plain coding specialist under Lean surface: deferred at Round 0, appended at tail after activate_tools(["device"]).
        let mut coder = AgentConfig::default_hub();
        coder.id = "coder".into();
        coder.is_hub = false;
        coder.category = "engineering".into();
        let mut sess = HotSession::new_main("coder");
        let r0 = mgr.session_tool_definitions(&coder, &sess, true);
        assert!(
            !r0.iter().any(|t| t.name == "device_control"),
            "lean engineering agent should defer device_control at Round 0"
        );
        assert!(r0.iter().any(|t| t.name == "activate_tools"));

        sess.activated_tool_groups.push("device".into());
        let r1 = mgr.session_tool_definitions(&coder, &sess, true);
        assert_eq!(
            r1[..r0.len()],
            r0[..],
            "activating `device` must preserve Round-0 tool prefix byte-for-byte"
        );
        assert_eq!(r1.last().map(|t| t.name.as_str()), Some("device_control"));

        // 2. Specialist with `phone-autopilot` mounted gets `device_control` directly at Round 0.
        let mut pa = coder.clone();
        pa.id = "pa".into();
        pa.plugins.push("phone-autopilot".into());
        let pa_r0 = mgr.session_tool_definitions(&pa, &HotSession::new_main("pa"), true);
        assert!(pa_r0.iter().any(|t| t.name == "device_control"));

        // 3. Hub ConsumerApp planes: hidden on MAIN_DECISION, mounted directly on Action & General forks.
        let hub = AgentConfig::default_hub();
        let hub_main = mgr.session_tool_definitions(&hub, &HotSession::new_main(HUB_AGENT_ID), true);
        assert!(!hub_main.iter().any(|t| t.name == "device_control"));

        let mut action_fork = HotSession::new_main(HUB_AGENT_ID);
        action_fork.id = "fork-action-dev".into();
        action_fork.kind = SessionKind::Fork;
        action_fork.capability = Some(HubForkRole::Action.capability_tag());
        let af_tools = mgr.session_tool_definitions(&hub, &action_fork, true);
        assert!(af_tools.iter().any(|t| t.name == "device_control"));
    }

    #[test]
    fn back_brain_scoped_plugin_mounts_only_in_brain_ops_and_never_in_main() {
        use crate::domain::BRAIN_OPS_SESSION_ID;
        let tmp = tempdir().unwrap();
        let caps_dir = tmp.path().join("caps");
        let plugin_dir = caps_dir.join("plugins").join("backbrain-evo-test");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("PLUGIN.yaml"),
            r#"schema_version: 2
id: backbrain-evo-test
name: Back-Brain Evolution Test
version: 1.0.0
brain_scope: back_brain
default_back_brain_mount: true
description: Back-brain only evolution strategy plugin
capabilities:
  - tools
  - prompt
"#,
        )
        .unwrap();
        std::fs::write(
            plugin_dir.join("SKILL.md"),
            "---\nname: backbrain-evo-test\ndescription: back-brain only\n---\n\nUNIQUE_BACKBRAIN_EVOLUTION_MARKER\n",
        )
        .unwrap();

        // Also create 6 bulky normal plugins (> AUTO_INLINE_SKILL_BODY_BYTES combined) mounted on
        // hub to prove dedicated `back_brain` plugins STILL expand inline in `brain-ops` instead of
        // getting collapsed into 1-line index links.
        let mut bulky_ids = Vec::new();
        for i in 0..6 {
            let pid = format!("bulky-normal-{i}");
            let bdir = caps_dir.join("plugins").join(&pid);
            std::fs::create_dir_all(&bdir).unwrap();
            std::fs::write(
                bdir.join("PLUGIN.yaml"),
                format!("schema_version: 2\nid: {pid}\nname: Bulky {i}\nversion: 1.0.0\n"),
            )
            .unwrap();
            let big_body = "x".repeat(4500);
            std::fs::write(
                bdir.join("SKILL.md"),
                format!("---\nname: {pid}\ndescription: bulky normal plugin {i}\n---\n\n{big_body}\n"),
            )
            .unwrap();
            bulky_ids.push(pid);
        }

        let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
        let memory = MemoryStore::open(paths.clone()).unwrap();
        std::fs::create_dir_all(paths.data_dir().join("hub")).unwrap();
        std::fs::write(
            paths.data_dir().join("hub").join("mcp_servers.json"),
            serde_json::to_string(&serde_json::json!({
                "plugin-backbrain-evo-test": {
                    "id": "plugin-backbrain-evo-test",
                    "plugin_id": "backbrain-evo-test",
                    "transport": "http",
                    "url": "http://127.0.0.1:19999/mcp",
                    "description": "back-brain evolution mcp",
                    "args": Vec::<String>::new(),
                    "env_keys": Vec::<String>::new(),
                    "enabled": true,
                    "updated_at": Utc::now()
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let disabled = Arc::new(std::sync::RwLock::new(std::collections::HashSet::new()));
        let mgr = ContextManager::new(
            memory,
            CapabilityRegistry::new(caps_dir),
            CompactPolicy::default(),
            tmp.path(),
        )
        .with_disabled_plugins_handle(disabled.clone())
        .with_runtime_mode_handle(Arc::new(std::sync::RwLock::new(
            crate::runtime::RuntimeMode::ConsumerApp,
        )));

        let mut hub = AgentConfig::default_hub();
        hub.plugins = bulky_ids;
        let mut main_sess = HotSession::new_main(HUB_AGENT_ID);
        main_sess.entries.push(entry(1, MessageRole::User, "hi"));
        let main_ctx = mgr
            .assemble(&hub, &main_sess, AssembleOptions::default())
            .unwrap();
        assert!(
            !main_ctx.messages[0]
                .content
                .contains("UNIQUE_BACKBRAIN_EVOLUTION_MARKER"),
            "back_brain plugin SKILL must NEVER leak into Hub front-brain main"
        );
        assert!(
            !main_ctx.messages[0]
                .content
                .contains("plugin-backbrain-evo-test"),
            "back_brain plugin MCP must NEVER leak into Hub front-brain main"
        );

        let mut ops_sess = HotSession::new_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID);
        ops_sess.entries.push(entry(1, MessageRole::User, "patrol"));
        let ops_ctx = mgr
            .assemble(&hub, &ops_sess, AssembleOptions::default())
            .unwrap();
        assert!(
            ops_ctx.messages[0]
                .content
                .contains("UNIQUE_BACKBRAIN_EVOLUTION_MARKER"),
            "default_back_brain_mount plugin SKILL must auto-mount into Hub brain-ops"
        );
        assert!(
            ops_ctx.messages[0]
                .content
                .contains("plugin-backbrain-evo-test"),
            "default_back_brain_mount plugin MCP must mount into Hub brain-ops"
        );
        assert!(ops_ctx.tools.iter().any(|t| t.name == "mcp_call"));

        // Disabling the plugin immediately unmounts it from brain-ops.
        disabled
            .write()
            .unwrap()
            .insert("backbrain-evo-test".to_owned());
        let ops_disabled = mgr
            .assemble(&hub, &ops_sess, AssembleOptions::default())
            .unwrap();
        assert!(
            !ops_disabled.messages[0]
                .content
                .contains("UNIQUE_BACKBRAIN_EVOLUTION_MARKER"),
            "disabled back_brain plugin must be excluded from brain-ops"
        );
        assert!(!ops_disabled
            .messages[0]
            .content
            .contains("plugin-backbrain-evo-test"));
        disabled.write().unwrap().clear();

        // Specialist opting in via `agent.plugins` gets it ONLY in specialist `brain-ops`, never in `main`.
        let mut specialist = AgentConfig::default_hub();
        specialist.id = "coder".into();
        specialist.is_hub = false;
        specialist.plugins.push("backbrain-evo-test".into());
        let mut spec_main = HotSession::new_main("coder");
        spec_main.entries.push(entry(1, MessageRole::User, "hi"));
        let spec_main_ctx = mgr
            .assemble(&specialist, &spec_main, AssembleOptions::default())
            .unwrap();
        assert!(!spec_main_ctx.messages[0]
            .content
            .contains("UNIQUE_BACKBRAIN_EVOLUTION_MARKER"));
        assert!(!spec_main_ctx.messages[0]
            .content
            .contains("plugin-backbrain-evo-test"));

        let mut spec_ops = HotSession::new_hub_mind("coder", BRAIN_OPS_SESSION_ID);
        spec_ops
            .entries
            .push(entry(1, MessageRole::User, "reflect"));
        let spec_ops_ctx = mgr
            .assemble(&specialist, &spec_ops, AssembleOptions::default())
            .unwrap();
        assert!(spec_ops_ctx.messages[0]
            .content
            .contains("UNIQUE_BACKBRAIN_EVOLUTION_MARKER"));
        assert!(spec_ops_ctx.messages[0]
            .content
            .contains("plugin-backbrain-evo-test"));
        assert!(
            spec_ops_ctx.tools.iter().any(|t| t.name == "memory_recall"),
            "specialist brain-ops should have Round-0 memory_recall without extra activate_tools round"
        );
    }

    #[test]
    fn specialist_brain_ops_maps_agent_workspace_repo_not_outer_workspace_root() {
        let outer = tempdir().unwrap();
        let repo_dir = outer.path().join("projects/my-demo-repo");
        std::fs::create_dir_all(repo_dir.join("src")).unwrap();
        std::fs::write(repo_dir.join("src/widget.py"), "def compute_widget():\n    return 42\n")
            .unwrap();
        assert!(std::process::Command::new("git")
            .args(["-C", &repo_dir.display().to_string(), "init", "-q"])
            .status()
            .unwrap()
            .success());
        assert!(std::process::Command::new("git")
            .args(["-C", &repo_dir.display().to_string(), "add", "src/widget.py"])
            .status()
            .unwrap()
            .success());

        let data_dir = outer.path().join(".data");
        let paths = DataPaths::from_data_dir(&data_dir);
        let memory = MemoryStore::open(paths).unwrap();
        let caps = CapabilityRegistry::new(outer.path().join("_ai"));
        let mgr = ContextManager::new(memory, caps, CompactPolicy::default(), outer.path());

        let mut specialist = AgentConfig::default_hub();
        specialist.id = "demo-lead".into();
        specialist.name = "Demo Lead".into();
        specialist.is_hub = false;
        specialist.category = "engineering".into();
        specialist.workspace = Some(repo_dir.display().to_string());

        let mut sess = HotSession::new_hub_mind("demo-lead", crate::domain::BRAIN_OPS_SESSION_ID);
        sess.entries.push(entry(1, MessageRole::User, "Fix compute_widget"));

        let ctx = mgr
            .assemble(&specialist, &sess, AssembleOptions::default())
            .unwrap();
        let sys = &ctx.messages[0].content;
        assert!(
            sys.contains("## Workspace Files") && sys.contains("src/widget.py"),
            "specialist brain-ops must receive repo map of its own agent.workspace, got:\n{sys}"
        );
        assert!(
            sys.contains("Bounded Contract Verification"),
            "specialist brain-ops must receive upgraded Bounded Contract Verification discipline"
        );
        let r0_names: Vec<&str> = ctx.tools.iter().map(|t| t.name.as_str()).collect();
        assert!(
            r0_names.contains(&"memory_recall") && !r0_names.contains(&"memory_write"),
            "specialist brain-ops should keep memory_recall resident while deferring memory_write at Round 0, got: {r0_names:?}"
        );
        assert!(r0_names.contains(&"activate_tools"));

        // Activating `memory` appends memory_write strictly at the tail without shifting Round-0 prefix.
        sess.activated_tool_groups.push("memory".into());
        let ctx_r1 = mgr
            .assemble(&specialist, &sess, AssembleOptions::default())
            .unwrap();
        assert_eq!(
            ctx_r1.tools[..ctx.tools.len()],
            ctx.tools[..],
            "activating `memory` on specialist brain-ops must preserve Round-0 tool prefix byte-for-byte"
        );
        let r1_names: Vec<&str> = ctx_r1.tools.iter().map(|t| t.name.as_str()).collect();
        assert!(r1_names.contains(&"memory_recall") && r1_names.contains(&"memory_write"));
    }

    #[test]
    fn live_branch_matches_brain_ops_system_tools_and_prefix_byte_for_byte() {
        let outer = tempdir().unwrap();
        let data_dir = outer.path().join(".data");
        let paths = DataPaths::from_data_dir(&data_dir);
        let memory = MemoryStore::open(paths).unwrap();
        let caps = CapabilityRegistry::new(outer.path().join("_ai"));
        let mgr = ContextManager::new(memory, caps, CompactPolicy::default(), outer.path());

        let mut specialist = AgentConfig::default_hub();
        specialist.id = "dev-lead".into();
        specialist.name = "Dev Lead".into();
        specialist.is_hub = false;
        specialist.category = "engineering".into();

        let mut brain = HotSession::new_hub_mind("dev-lead", crate::domain::BRAIN_OPS_SESSION_ID);
        brain.summary = Some("Prior summary anchor".into());
        brain.watermark_seq = 10;
        brain.activated_tool_groups = vec!["memory".into()];
        brain.entries.push(entry(11, MessageRole::User, "Inspect module A"));
        brain.entries.push(entry(12, MessageRole::Assistant, "Module A uses token bucket."));

        let mut live = brain.clone();
        live.id = "bg-live-deadbeef".into();
        live.parent_session_id = Some(crate::domain::BRAIN_OPS_SESSION_ID.into());
        live.capability = Some("live_branch".into());
        live.goal = Some("并发多窗口自动分支（完结自动合并回主会话）".into());
        live.entries.push(entry(13, MessageRole::User, "Concurrent window B question"));

        let ctx_brain = mgr
            .assemble(&specialist, &brain, AssembleOptions::default())
            .unwrap();
        let ctx_live = mgr
            .assemble(&specialist, &live, AssembleOptions::default())
            .unwrap();

        assert_eq!(
            ctx_live.messages[0].content, ctx_brain.messages[0].content,
            "bg-live-* System Prompt must match brain-ops byte-for-byte for Round-1 KV-cache reuse"
        );
        assert_eq!(
            ctx_live.tools, ctx_brain.tools,
            "bg-live-* tool schemas must match brain-ops byte-for-byte (including activated_tool_groups)"
        );
        assert_eq!(
            ctx_live.messages[..ctx_brain.messages.len()],
            ctx_brain.messages[..],
            "bg-live-* inherited conversation prefix must match brain-ops byte-for-byte"
        );
        assert!(
            ctx_live.messages[0].content.contains("Specialist Single True Brain"),
            "bg-live-* must retain Specialist Single True Brain discipline (not Background Session)"
        );
    }
}
