use super::*;

#[test]
fn normalize_agent_id_prevents_path_traversal_and_preserves_default() {
    assert_eq!(normalize_browser_agent_id(None), DEFAULT_BROWSER_AGENT_ID);
    assert_eq!(
        normalize_browser_agent_id(Some("")),
        DEFAULT_BROWSER_AGENT_ID
    );
    assert_eq!(
        normalize_browser_agent_id(Some("  ")),
        DEFAULT_BROWSER_AGENT_ID
    );
    assert_eq!(
        normalize_browser_agent_id(Some("default")),
        DEFAULT_BROWSER_AGENT_ID
    );
    assert_eq!(
        normalize_browser_agent_id(Some(HUB_AGENT_ID)),
        DEFAULT_BROWSER_AGENT_ID
    );
    assert_eq!(
        normalize_browser_agent_id(Some("proj-astmora")),
        "proj-astmora"
    );
    assert_eq!(
        normalize_browser_agent_id(Some("product-experience-officer")),
        "product-experience-officer"
    );
    let traversal = normalize_browser_agent_id(Some("../../etc/passwd"));
    assert!(!traversal.contains('/'));
    assert!(!traversal.contains('\\'));
    assert!(!traversal.contains('.'));
    assert_eq!(traversal, "etc_passwd");
}

/// fb_996e7028b25c (defect A): AI-side hand_back_ai must NEVER lift a
/// user-initiated Human takeover (initiator safety red line, fb_cc7f35537a33
/// family), while agent-raised HumanRequested states stay revertible.
#[test]
fn hand_back_ai_guarded_respects_user_initiated_takeover() {
    let tmp = tempfile::tempdir().unwrap();
    let root = BrowserManager::new(tmp.path().to_path_buf());
    let slot = root.for_agent(None);

    slot.set_control_mode(ControlMode::Human, "user", "用户手动接管");
    let out = hand_back_ai_guarded(&slot, "proj-astmora");
    assert!(!out.ok, "AI must not lift a user takeover");
    assert!(
        out.content.contains("不能自行交还"),
        "denial must carry actionable guidance"
    );
    assert_eq!(slot.current_control().mode, ControlMode::Human);

    slot.set_control_mode(ControlMode::HumanRequested, "proj-astmora", "request_human flow");
    let out2 = hand_back_ai_guarded(&slot, "proj-astmora");
    assert!(out2.ok, "agent-raised HumanRequested is revertible by the agent");
    assert_eq!(slot.current_control().mode, ControlMode::Agent);

    slot.set_control_mode(ControlMode::Human, "user", "用户手动接管");
    slot.hand_back_to_agent_by_user("用户点击交还");
    assert_eq!(slot.current_control().mode, ControlMode::Agent);
    assert!(slot.current_control().owner.is_empty());
}

#[test]
fn for_agent_isolates_profile_dir_policy_control_and_bridge() {
    let tmp = tempfile::tempdir().unwrap();
    let root = BrowserManager::new(tmp.path().to_path_buf());
    root.set_server_origin("http://127.0.0.1:9999/".to_owned());

    let hub_slot = root.for_agent(None);
    let dev_slot = root.for_agent(Some("proj-astmora"));
    let peo_slot = root.for_agent(Some("product-experience-officer"));

    assert_eq!(hub_slot.agent_id(), DEFAULT_BROWSER_AGENT_ID);
    assert_eq!(hub_slot.profile_dir(), tmp.path().join("browser-profile"));
    assert_eq!(dev_slot.agent_id(), "proj-astmora");
    assert_eq!(
        dev_slot.profile_dir(),
        tmp.path().join("browser-profiles").join("proj-astmora")
    );
    assert_eq!(peo_slot.agent_id(), "product-experience-officer");
    assert_eq!(
        peo_slot.profile_dir(),
        tmp.path()
            .join("browser-profiles")
            .join("product-experience-officer")
    );
    assert_eq!(dev_slot.server_origin(), "http://127.0.0.1:9999");

    // Mutating policy & control on proj-astmora must NOT bleed into product-experience-officer or hub.
    dev_slot.set_policy_mode(PolicyMode::ReadOnly);
    dev_slot.set_control_mode(ControlMode::Human, "user", "login");
    assert_eq!(dev_slot.current_policy(), PolicyMode::ReadOnly);
    assert_eq!(dev_slot.current_control().mode, ControlMode::Human);
    assert_eq!(peo_slot.current_policy(), PolicyMode::Auto);
    assert_eq!(peo_slot.current_control().mode, ControlMode::Agent);
    assert_eq!(hub_slot.current_policy(), PolicyMode::Auto);

    // Native bridge on peo_slot must NOT affect dev_slot.
    let (tx, _rx) = mpsc::unbounded_channel();
    let bid = peo_slot.register_native_bridge(tx);
    assert!(peo_slot.has_native_bridge());
    assert!(!dev_slot.has_native_bridge());
    assert_eq!(
        peo_slot.state_snapshot()["agent_id"],
        "product-experience-officer"
    );
    assert_eq!(peo_slot.state_snapshot()["native_bridge_connected"], true);
    assert_eq!(dev_slot.state_snapshot()["agent_id"], "proj-astmora");
    assert_eq!(dev_slot.state_snapshot()["native_bridge_connected"], false);
    peo_slot.unregister_native_bridge(bid);

    // `list_profiles` includes all 3 slots plus any persisted on-disk directory.
    std::fs::create_dir_all(tmp.path().join("browser-profiles").join("persisted-only"))
        .unwrap();
    let list = root.list_profiles();
    let ids: Vec<String> = list["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["agent_id"].as_str().map(ToOwned::to_owned))
        .collect();
    assert!(ids.contains(&DEFAULT_BROWSER_AGENT_ID.to_owned()));
    assert!(ids.contains(&"proj-astmora".to_owned()));
    assert!(ids.contains(&"product-experience-officer".to_owned()));
    assert!(ids.contains(&"persisted-only".to_owned()));
}

#[test]
fn split_text_pseudo_selector_shared_contract_from_browser_mod() {
    // The mod.rs side re-exports the cdp splitter; verify the shared contract used by
    // resolve_selector_center / wait_for / inspect.
    let (base, text) =
        cdp::split_text_pseudo_selector(r#"button[role="menuitem"]:has-text("Astmora")"#);
    assert_eq!(base, r#"button[role="menuitem"]"#);
    assert_eq!(text.as_deref(), Some("Astmora"));

    let (base, text) = cdp::split_text_pseudo_selector("button:has-text('去设置')");
    assert_eq!(base, "button");
    assert_eq!(text.as_deref(), Some("去设置"));

    let (base, text) = cdp::split_text_pseudo_selector("#plain-id");
    assert_eq!(base, "#plain-id");
    assert!(text.is_none());
}

#[test]
fn parse_screencast_format_defaults_to_png_and_accepts_jpeg() {
    assert_eq!(parse_screencast_format(None), ScreencastFormat::Png);
    assert_eq!(parse_screencast_format(Some("")), ScreencastFormat::Png);
    assert_eq!(parse_screencast_format(Some("png")), ScreencastFormat::Png);
    assert_eq!(
        parse_screencast_format(Some("  unknown ")),
        ScreencastFormat::Png
    );
    assert_eq!(
        parse_screencast_format(Some("jpeg")),
        ScreencastFormat::Jpeg { quality: 92 }
    );
    assert_eq!(
        parse_screencast_format(Some(" JPG ")),
        ScreencastFormat::Jpeg { quality: 92 }
    );
}

#[test]
fn extract_encoded_image_dimensions_parses_png_and_jpeg_headers() {
    // Minimal PNG header + IHDR (2520 x 1425)
    let mut png = Vec::from(&b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"[..]);
    png.extend_from_slice(&2520u32.to_be_bytes());
    png.extend_from_slice(&1425u32.to_be_bytes());
    assert_eq!(extract_encoded_image_dimensions(&png), Some((2520, 1425)));

    // Minimal JPEG SOI + APP0 (length 4) + SOF0 (length 8, precision 8, h=1188, w=2100)
    let jpeg_sof0 = [
        0xFF, 0xD8, // SOI
        0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, // APP0 dummy
        0xFF, 0xC0, 0x00, 0x08, 0x08, // SOF0 header
        0x04, 0xA4, // height 1188
        0x08, 0x34, // width 2100
        0x01, // 1 component
    ];
    assert_eq!(
        extract_encoded_image_dimensions(&jpeg_sof0),
        Some((2100, 1188))
    );

    // Minimal JPEG with fill 0xFF bytes + SOF2 progressive (h=950, w=1680)
    let jpeg_sof2 = [
        0xFF, 0xD8, 0xFF, 0xFF, 0xC2, 0x00, 0x07, 0x08, 0x03, 0xB6, // 950
        0x06, 0x90, // 1680
    ];
    assert_eq!(
        extract_encoded_image_dimensions(&jpeg_sof2),
        Some((1680, 950))
    );

    // Invalid / truncated inputs
    assert_eq!(extract_encoded_image_dimensions(&[]), None);
    assert_eq!(extract_encoded_image_dimensions(b"\x89PNG\r\n\x1a\n"), None);
    assert_eq!(extract_encoded_image_dimensions(&[0xFF, 0xD8, 0xFF]), None);
}

#[test]
fn screencast_frame_alignment_accepts_normal_and_rejects_compositor_glitches() {
    // Normal 1x, 1.25x, 1.5x, 2x frames pass
    let vp_1x = ViewportState {
        width: 1680,
        height: 950,
        dpr: 1.0,
        mobile: false,
        target: None,
    };
    assert!(is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 1680, "deviceHeight": 950 })),
        Some((1680, 950)),
        &vp_1x
    ));

    // 1.1x zoom fractional rounding (1919x1079 vs expected 1920x1079) stays within 2px tolerance
    let vp_1_1x = ViewportState {
        width: 1745,
        height: 981,
        dpr: 1.1,
        mobile: false,
        target: None,
    };
    assert!(is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 1745, "deviceHeight": 981 })),
        Some((1919, 1079)),
        &vp_1_1x
    ));

    // 1.25x normal vs Chromium concurrent captureScreenshot anomaly (dw=1050, dh=593, 2097x1186)
    let vp_1_25x = ViewportState {
        width: 1680,
        height: 950,
        dpr: 1.25,
        mobile: false,
        target: None,
    };
    assert!(is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 1680, "deviceHeight": 950 })),
        Some((2100, 1188)),
        &vp_1_25x
    ));
    assert!(!is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 1050, "deviceHeight": 593 })),
        Some((2097, 1186)),
        &vp_1_25x
    ));

    // 1.5x normal vs compositor glitch (dw=1260, dh=712)
    let vp_1_5x = ViewportState {
        width: 1680,
        height: 950,
        dpr: 1.5,
        mobile: false,
        target: None,
    };
    assert!(is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 1680, "deviceHeight": 950 })),
        Some((2520, 1425)),
        &vp_1_5x
    ));
    assert!(!is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 1260, "deviceHeight": 712 })),
        Some((2520, 1424)),
        &vp_1_5x
    ));

    // Stale pre-resize pixel frame (1380x920 when viewport expects 1680x950)
    assert!(!is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 1680, "deviceHeight": 950 })),
        Some((1380, 920)),
        &vp_1x
    ));

    // 2x normal
    let vp_2x = ViewportState {
        width: 1680,
        height: 950,
        dpr: 2.0,
        mobile: false,
        target: None,
    };
    assert!(is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 1680, "deviceHeight": 950 })),
        Some((3360, 1900)),
        &vp_2x
    ));

    // 3.5x high-DPI portrait mobile (OPPO QHD+ 411x731 @ 3.5 -> 1439x2559 or 1438x2558)
    let vp_3_5x = ViewportState {
        width: 411,
        height: 731,
        dpr: 3.5,
        mobile: true,
        target: None,
    };
    assert_eq!(expected_screencast_pixel_size(&vp_3_5x), (1439, 2559));
    assert!(is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 411, "deviceHeight": 731 })),
        Some((1439, 2559)),
        &vp_3_5x
    ));
    assert!(is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 411, "deviceHeight": 731 })),
        Some((1438, 2558)),
        &vp_3_5x
    ));

    // 4.0x ultra-high-DPI portrait mobile (411x731 @ 4.0 -> 1644x2924, no 2880 height clip)
    let vp_4x = ViewportState {
        width: 411,
        height: 731,
        dpr: 4.0,
        mobile: true,
        target: None,
    };
    assert_eq!(expected_screencast_pixel_size(&vp_4x), (1644, 2924));
    assert!(is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 411, "deviceHeight": 731 })),
        Some((1644, 2924)),
        &vp_4x
    ));

    // Oversized desktop viewport preserves aspect ratio when clamped to SCREENCAST_MAX_EDGE_PX (3840)
    let vp_desktop_3_5x = ViewportState {
        width: 1280,
        height: 800,
        dpr: 3.5,
        mobile: false,
        target: None,
    };
    assert_eq!(expected_screencast_pixel_size(&vp_desktop_3_5x), (3840, 2400));
    assert!(is_screencast_frame_aligned(
        Some(&json!({ "deviceWidth": 1280, "deviceHeight": 800 })),
        Some((3840, 2400)),
        &vp_desktop_3_5x
    ));
}

#[test]
fn state_snapshot_advertises_managed_max_dpr() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = BrowserManager::new(tmp.path().to_path_buf());
    let snap = mgr.state_snapshot();
    assert_eq!(snap["backend"]["mode"], "managed");
    assert_eq!(snap["backend"]["max_dpr"], MANAGED_CHROMIUM_MAX_DPR);
    assert_eq!(mgr.max_screencast_dpr(), MANAGED_CHROMIUM_MAX_DPR);
}

#[test]
fn client_screencast_format_override_parses_clamps_and_resets() {
    assert_eq!(parse_client_screencast_format(None, None), None);
    assert_eq!(parse_client_screencast_format(Some("webp"), Some(80)), None);
    assert_eq!(
        parse_client_screencast_format(Some("jpeg"), None),
        Some(ScreencastFormat::Jpeg { quality: 82 })
    );
    assert_eq!(
        parse_client_screencast_format(Some(" JPG "), Some(20)),
        Some(ScreencastFormat::Jpeg { quality: 55 })
    );
    assert_eq!(
        parse_client_screencast_format(Some("jpeg"), Some(120)),
        Some(ScreencastFormat::Jpeg { quality: 95 })
    );
    assert_eq!(
        parse_client_screencast_format(Some("PNG"), None),
        Some(ScreencastFormat::Png)
    );

    let tmp = tempfile::tempdir().unwrap();
    let mgr = BrowserManager::new(tmp.path().to_path_buf());
    assert_eq!(mgr.effective_screencast_format(), ScreencastFormat::Png);
    {
        let mut st = mgr.inner.state.lock().unwrap();
        st.stream_format_override = Some(ScreencastFormat::Jpeg { quality: 82 });
    }
    assert_eq!(
        mgr.effective_screencast_format(),
        ScreencastFormat::Jpeg { quality: 82 }
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(mgr.stop_screencast());
    assert_eq!(mgr.effective_screencast_format(), ScreencastFormat::Png);

    // Initial WS query / Mesh auto-override helper + network-paced ACK delay.
    assert!(mgr.apply_client_stream_format(Some("jpeg"), Some(78)));
    assert_eq!(
        mgr.effective_screencast_format(),
        ScreencastFormat::Jpeg { quality: 78 }
    );
    assert!(!mgr.apply_client_stream_format(Some("jpeg"), Some(78)));
    assert_eq!(mgr.screencast_ack_delay_ms(), 0);
    mgr.note_stream_frame_sent(12);
    assert_eq!(mgr.screencast_ack_delay_ms(), 0);
    mgr.note_stream_frame_sent(200);
    assert!(mgr.screencast_ack_delay_ms() >= 40);
    mgr.note_stream_frame_sent(800);
    assert!(mgr.screencast_ack_delay_ms() <= 220);
}

#[test]
fn high_risk_detection_handles_zh_and_english_word_boundaries() {
    assert_eq!(
        detect_high_risk_action("确认删除这条记录", None).as_deref(),
        Some("删除")
    );
    assert_eq!(
        detect_high_risk_action("立即发布生产版本", None).as_deref(),
        Some("发布")
    );
    assert_eq!(
        detect_high_risk_action("BUTTON Delete Project", None).as_deref(),
        Some("delete")
    );
    assert_eq!(
        detect_high_risk_action("button Confirm Payment now", Some("#checkout-btn")).as_deref(),
        Some("confirm payment")
    );
    // Non-risk words containing substring fragments like "display" / "replay" / "layout" must NOT trigger
    assert_eq!(
        detect_high_risk_action("Display Chart Layout Replay", Some("#chart-btn")),
        None
    );
    assert_eq!(
        detect_high_risk_action("查看详情 保存草稿", Some("#save-draft")),
        None
    );
}

#[test]
fn url_query_redaction_masks_sensitive_params_and_preserves_safe_params() {
    assert_eq!(
        redact_url_query_secrets("https://example.com/api?page=2&token=secret123&tab=logs"),
        "https://example.com/api?page=2&token=%5BREDACTED%5D&tab=logs"
    );
    assert_eq!(
        redact_url_query_secrets("https://example.com/api?page=2&q=hello"),
        "https://example.com/api?page=2&q=hello"
    );
}

#[test]
fn browser_tab_lease_lifecycle_grants_lists_and_revokes() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = BrowserManager::new(tmp.path().to_path_buf());
    let lease = mgr
        .grant_tab_lease(
            "proj-dev",
            Some("apps"),
            Some("tab-123".to_owned()),
            BrowserLeaseMode::Interactive,
            600,
            true,
            "禅道看板".to_owned(),
            "http://zentao.local/my/".to_owned(),
        )
        .unwrap();

    assert_eq!(lease.grantee_agent_id, "proj-dev");
    assert_eq!(lease.source_profile, "apps");
    assert_eq!(lease.target_tab_id.as_deref(), Some("tab-123"));
    assert_eq!(lease.mode, BrowserLeaseMode::Interactive);
    assert!(lease.require_high_risk_approval);

    let fetched = mgr.get_active_lease_for_agent("proj-dev").unwrap();
    assert_eq!(fetched.lease_id, lease.lease_id);
    assert_eq!(mgr.list_leases(Some("apps"), None).len(), 1);
    assert_eq!(mgr.list_leases(Some("hub"), None).len(), 0);

    let revoked = mgr.revoke_lease(&lease.lease_id).unwrap();
    assert_eq!(revoked.lease_id, lease.lease_id);
    assert!(mgr.get_active_lease_for_agent("proj-dev").is_none());
    assert!(mgr.list_leases(None, None).is_empty());
}

#[test]
fn high_risk_approval_resolves_approve_reject_and_lease_revoke_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = BrowserManager::new(tmp.path().to_path_buf());
    let apps_mgr = mgr.for_agent(Some("apps"));
    let mut rx = apps_mgr.subscribe_stream();
    let rt = tokio::runtime::Runtime::new().unwrap();

    // 1. Approve flow
    rt.block_on(async {
        let mgr_wait = apps_mgr.clone();
        let handle = tokio::spawn(async move {
            mgr_wait
                .await_high_risk_approval(
                    "proj-dev",
                    "click",
                    120.0,
                    240.0,
                    Some(ActionRect {
                        x: 100.0,
                        y: 220.0,
                        width: 80.0,
                        height: 36.0,
                    }),
                    "点击「删除项目」".to_owned(),
                    "删除项目".to_owned(),
                    "删除",
                )
                .await
        });

        // Wait briefly for PendingApprovalEntry to register
        let mut approval_id = String::new();
        for _ in 0..30 {
            let pending = apps_mgr.pending_approvals_for_profile();
            if let Some(first) = pending.first() {
                approval_id = first.approval_id.clone().unwrap_or_default();
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!approval_id.is_empty());
        let resolved = apps_mgr.resolve_approval(&approval_id, true).unwrap();
        assert_eq!(resolved.status, "approved");
        assert!(handle.await.unwrap().is_ok());

        // 2. Lease revoke auto-rejects any pending approval for that grantee
        mgr.grant_tab_lease(
            "proj-dev",
            Some("apps"),
            Some("tab-1".to_owned()),
            BrowserLeaseMode::Interactive,
            600,
            true,
            "Test".to_owned(),
            "https://example.com".to_owned(),
        )
        .unwrap();
        let mgr_wait2 = apps_mgr.clone();
        let handle2 = tokio::spawn(async move {
            mgr_wait2
                .await_high_risk_approval(
                    "proj-dev",
                    "click",
                    50.0,
                    60.0,
                    None,
                    "点击「确认发布」".to_owned(),
                    "确认发布".to_owned(),
                    "发布",
                )
                .await
        });
        let mut found = false;
        for _ in 0..30 {
            if !apps_mgr.pending_approvals_for_profile().is_empty() {
                found = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(found);
        assert!(mgr.revoke_lease("proj-dev").is_some());
        assert!(handle2.await.unwrap().is_err());

        // Verify AgentAction events reached stream subscriber
        let mut saw_awaiting = false;
        while let Ok(ev) = rx.try_recv() {
            if let StreamEvent::AgentAction(act) = ev {
                if act.status == "awaiting_approval" {
                    saw_awaiting = true;
                }
            }
        }
        assert!(saw_awaiting);
    });
}
