use axum::{
    extract::DefaultBodyLimit,
    routing::{any, delete, get, patch, post, put},
    Router,
};

use super::{
    channels, control, device_locks, devices, files, group_voice, groups, install, live_control,
    mesh, openilink, plugins, system::list_clients, wecom, AppState,
};

pub(super) fn mesh_and_compute_routes() -> Router<AppState> {
    Router::new()
        // Astmora Mesh (TUN-less QUIC P2P + Hub Directory & Relay)
        .route("/api/mesh/status", get(mesh::get_mesh_status))
        .route("/api/mesh/hub/connect", post(mesh::hub_connect))
        .route("/api/mesh/hub/register", post(mesh::hub_register))
        .route("/api/mesh/hub/login", post(mesh::hub_login))
        .route("/api/mesh/hub/email/send-code", post(mesh::hub_send_email_code))
        .route("/api/mesh/hub/email/login", post(mesh::hub_email_login))
        .route("/api/mesh/hub/oauth/start", post(mesh::hub_oauth_start))
        .route("/api/mesh/hub/oauth/poll", post(mesh::hub_oauth_poll))
        .route("/api/mesh/hub/logout", post(mesh::hub_logout))
        .route("/api/mesh/hub/unbind", post(mesh::hub_unbind))
        .route("/api/mesh/self/name", patch(mesh::rename_mesh_self))
        .route("/api/mesh/nodes", get(mesh::list_mesh_nodes))
        .route("/api/mesh/nodes/compact-ips", post(mesh::compact_mesh_ips))
        .route("/api/mesh/nodes/{node_id}/name", patch(mesh::rename_mesh_node))
        .route("/api/mesh/nodes/{node_id}/ip", patch(mesh::set_mesh_node_ip))
        .route("/api/mesh/nodes/{node_id}/domain", patch(mesh::set_mesh_node_domain))
        // Multi-Group Device Mesh Management
        .route(
            "/api/mesh/groups",
            get(mesh::list_mesh_groups).post(mesh::create_mesh_group),
        )
        .route("/api/mesh/groups/join", post(mesh::join_mesh_group))
        .route(
            "/api/mesh/groups/{group_id}",
            get(mesh::get_mesh_group)
                .patch(mesh::update_mesh_group)
                .delete(mesh::delete_mesh_group),
        )
        .route(
            "/api/mesh/groups/{group_id}/invites",
            post(mesh::create_mesh_group_invite),
        )
        .route(
            "/api/mesh/groups/{group_id}/invites/{invite_id}",
            delete(mesh::revoke_mesh_group_invite),
        )
        .route(
            "/api/mesh/groups/{group_id}/members/{node_id}",
            patch(mesh::update_mesh_group_member).delete(mesh::remove_mesh_group_member),
        )
        .route("/api/mesh/ping/{node_id}", post(mesh::ping_mesh_node))
        .route("/api/mesh/pair/create", post(mesh::create_mesh_pair_invite))
        .route("/api/mesh/pair/redeem", post(mesh::redeem_mesh_pair_invite))
        .route("/api/mesh/grants", get(mesh::list_mesh_grants))
        .route(
            "/api/mesh/grants/{grant_id}",
            delete(mesh::revoke_mesh_grant),
        )
        .route("/api/mesh/tunnels/open", post(mesh::open_mesh_tunnel))
        .route(
            "/api/mesh/tunnels/{node_id}",
            delete(mesh::close_mesh_tunnel),
        )
        // Optional L3 Virtual NIC (TUN) control
        .route(
            "/api/mesh/tun",
            get(mesh::get_mesh_tun_status).post(mesh::update_mesh_tun),
        )
        // Mesh Network Management (Exit Node, Subnet Router & Jump Port Forwards)
        .route("/api/mesh/network/status", get(mesh::get_mesh_network_status))
        .route("/api/mesh/network/exit", post(mesh::update_mesh_exit_network))
        .route("/api/mesh/network/jump", post(mesh::create_mesh_jump_rule))
        .route(
            "/api/mesh/network/jump/{id}",
            patch(mesh::update_mesh_jump_rule).delete(mesh::delete_mesh_jump_rule),
        )
        .route(
            "/api/mesh/network/probe",
            post(mesh::probe_mesh_network_target),
        )
        // Wildcard Public Domain Ingress Route Management (Loopback Admin -> Hub)
        .route(
            "/api/mesh/domains",
            get(mesh::list_mesh_domain_routes).post(mesh::create_mesh_domain_route),
        )
        .route(
            "/api/mesh/domains/{id}",
            patch(mesh::update_mesh_domain_route).delete(mesh::delete_mesh_domain_route),
        )
        // Authenticated Mesh-Peer-Only Remote Execution RPCs (Hands + Remote ACP)
        .route("/api/mesh/rpc/info", get(mesh::rpc_info))
        .route("/api/mesh/rpc/tool", post(mesh::rpc_exec_tool))
        .route("/api/mesh/rpc/acp/agents", get(mesh::rpc_list_acp_agents))
        .route(
            "/api/mesh/rpc/acp/agents/{id}/probe",
            post(mesh::rpc_probe_acp_agent),
        )
        .route("/api/mesh/rpc/acp/close", post(mesh::rpc_close_acp_window))
        .route("/api/mesh/rpc/acp/turn/ws", get(mesh::rpc_acp_turn_ws))
        // Same-Account Mesh Agent Discovery, Direct Chat Proxy, and Agent-to-Agent Collaboration
        .route(
            "/api/mesh/rpc/agents",
            get(crate::mesh_agents::rpc_list_agents),
        )
        .route(
            "/api/mesh/rpc/agents/{agent_id}/ask",
            post(crate::mesh_agents::rpc_ask_agent),
        )
        .route(
            "/api/mesh/rpc/agents/{agent_id}/delegate",
            post(crate::mesh_agents::rpc_delegate_agent),
        )
        .route(
            "/api/mesh/rpc/agents/{agent_id}/delegate/{directive_id}",
            get(crate::mesh_agents::rpc_delegate_status),
        )
        .route(
            "/api/mesh/rpc/agents/{agent_id}/delegate/{directive_id}/stop",
            post(crate::mesh_agents::rpc_delegate_stop),
        )
        .route(
            "/api/mesh/rpc/groups/{id}/key",
            get(groups::rpc_wrap_account_mesh_group_key),
        )
        .route("/api/mesh/agents", get(crate::mesh_agents::list_mesh_agents))
        .route(
            "/api/mesh/agents/self/{agent_id}",
            patch(crate::mesh_agents::update_self_agent_mesh_share),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/sessions",
            get(crate::mesh_agents::proxy_remote_agent_sessions)
                .post(crate::mesh_agents::proxy_remote_agent_sessions),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/sessions/{session_id}/context",
            get(crate::mesh_agents::proxy_remote_agent_session_context),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/sessions/{session_id}/stream",
            get(crate::mesh_agents::proxy_remote_agent_session_stream),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/history",
            get(crate::mesh_agents::proxy_remote_agent_history),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/chat",
            post(crate::mesh_agents::proxy_remote_agent_chat_sse),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/steer",
            post(crate::mesh_agents::proxy_remote_agent_steer),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/stop",
            post(crate::mesh_agents::proxy_remote_agent_stop),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/avatar",
            get(crate::mesh_agents::proxy_remote_agent_avatar),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/ask",
            post(crate::mesh_agents::local_ask_remote_agent),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/delegate",
            post(crate::mesh_agents::local_delegate_remote_agent),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/delegate/{directive_id}",
            get(crate::mesh_agents::local_delegate_remote_status),
        )
        .route(
            "/api/mesh/agents/{node_id}/{agent_id}/delegate/{directive_id}/stop",
            post(crate::mesh_agents::local_delegate_remote_stop),
        )
        .route(
            "/api/mesh/rpc/compute-share/catalog",
            get(crate::compute_share::rpc_catalog),
        )
        .route(
            "/api/mesh/rpc/compute-share/claim",
            post(crate::compute_share::rpc_claim),
        )
        .route(
            "/api/mesh/rpc/compute-share/forward/{provider_id}/{*rest}",
            post(crate::compute_share::rpc_forward),
        )
        .route(
            "/api/compute-share",
            get(crate::compute_share::get_share)
                .put(crate::compute_share::put_share)
                .delete(crate::compute_share::delete_share),
        )
        .route(
            "/api/compute-share/records",
            post(crate::compute_share::create_record),
        )
        .route(
            "/api/compute-share/records/{id}",
            patch(crate::compute_share::update_record)
                .delete(crate::compute_share::delete_record),
        )
        .route(
            "/api/compute-share/records/{id}/rotate-key",
            post(crate::compute_share::rotate_record_key),
        )
        .route(
            "/api/compute-share/key",
            post(crate::compute_share::create_key),
        )
        .route(
            "/api/compute-share/proxy/{node_id}/{provider_id}/{*rest}",
            post(crate::compute_share::proxy_forward),
        )
}

pub(super) fn group_chat_routes() -> Router<AppState> {
    Router::new()
        // End-to-End Encrypted Group Chat & Collaboration Groups (local + same-owner/paired multi-device)
        .route(
            "/api/groups",
            get(groups::list_groups).post(groups::create_group),
        )
        .route("/api/groups/join-invite", post(groups::join_invite))
        .route(
            "/api/groups/voice/active",
            get(group_voice::list_active_rooms),
        )
        .route(
            "/api/groups/{id}/voice/room",
            get(group_voice::get_group_voice_room),
        )
        .route(
            "/api/groups/{id}/voice/start",
            post(group_voice::start_group_voice),
        )
        .route(
            "/api/groups/{id}/voice/invite",
            post(group_voice::invite_group_voice),
        )
        .route(
            "/api/groups/{id}/voice/decline",
            post(group_voice::decline_group_voice),
        )
        .route(
            "/api/groups/{id}/voice/leave",
            post(group_voice::leave_group_voice),
        )
        .route(
            "/api/groups/{id}/voice/ws",
            get(group_voice::group_voice_ws_handler),
        )
        .route(
            "/api/groups/{id}",
            get(groups::get_group)
                .patch(groups::update_group)
                .delete(groups::delete_group),
        )
        .route("/api/groups/{id}/leave", post(groups::leave_group))
        .route("/api/groups/{id}/settings", get(groups::get_settings))
        .route("/api/groups/{id}/cache/clear", post(groups::clear_cache))
        .route("/api/groups/{id}/invite", get(groups::get_invite))
        .route("/api/groups/{id}/key", put(groups::set_group_key))
        .route("/api/groups/{id}/read", post(groups::mark_read))
        .route("/api/groups/{id}/members", get(groups::list_members))
        .route(
            "/api/groups/{id}/members/{node_id}",
            patch(groups::update_member).delete(groups::remove_member),
        )
        .route(
            "/api/groups/{id}/agents",
            get(groups::list_agents).post(groups::add_agent),
        )
        .route(
            "/api/groups/{id}/agents/{node_id}/{agent_id}",
            patch(groups::update_agent).delete(groups::remove_agent),
        )
        .route(
            "/api/groups/{id}/agent-settings",
            get(groups::list_group_agent_settings),
        )
        .route(
            "/api/groups/{id}/agents/{agent_id}/settings",
            get(groups::get_agent_settings).put(groups::put_agent_settings),
        )
        .route("/api/groups/{id}/search", get(groups::search_messages))
        .route(
            "/api/groups/{id}/agents/{agent_id}/stop",
            post(groups::stop_agent),
        )
        .route(
            "/api/groups/{id}/join-requests",
            get(groups::list_join_requests).post(groups::request_join),
        )
        .route(
            "/api/groups/{id}/join-requests/{request_id}/review",
            post(groups::review_join_request),
        )
        .route(
            "/api/groups/{id}/events",
            get(groups::list_events).post(groups::post_event),
        )
        .route(
            "/api/groups/{id}/events/{seq}/retry",
            post(groups::retry_event),
        )
        .route("/api/groups/{id}/sync", post(groups::sync_group))
        .route("/api/groups/{id}/summaries", post(groups::post_summary))
        .route(
            "/api/groups/{id}/tasks",
            get(groups::list_tasks).post(groups::create_task),
        )
        .route(
            "/api/groups/{id}/tasks/{task_id}/claim",
            post(groups::claim_task),
        )
        .route(
            "/api/groups/{id}/tasks/{task_id}/submit",
            post(groups::submit_task),
        )
        .route(
            "/api/groups/{id}/tasks/{task_id}/review",
            post(groups::review_task),
        )
        .route(
            "/api/groups/{id}/policy",
            get(groups::get_policy).put(groups::put_policy),
        )
        .route(
            "/api/groups/{id}/files",
            get(groups::list_files)
                .post(groups::upload_file)
                .layer(DefaultBodyLimit::max(104 * 1024 * 1024)),
        )
        .route(
            "/api/groups/{id}/files/{file_id}",
            delete(groups::delete_file),
        )
        .route(
            "/api/groups/{id}/files/{file_id}/content",
            get(groups::get_file_content),
        )
        .route(
            "/api/groups/{id}/files/{file_id}/preview",
            get(groups::get_file_preview),
        )
}


pub(super) fn plugin_and_sync_routes() -> Router<AppState> {
    Router::new()
        .route("/api/plugins/market", get(plugins::list_market))
        .route("/api/plugins/market/sync", post(plugins::sync_market))
        .route(
            "/api/plugins/market/sources",
            post(plugins::add_market_source),
        )
        .route(
            "/api/plugins/market/sources/{id}",
            delete(plugins::remove_market_source),
        )
        .route(
            "/api/plugins/market/install/plugin",
            post(plugins::install_market_plugin),
        )
        .route(
            "/api/plugins/market/install/blueprint",
            post(plugins::install_market_blueprint),
        )
        .route(
            "/api/plugins/market/uninstall/plugin",
            post(plugins::uninstall_market_plugin),
        )
        .route(
            "/api/plugins/market/publish",
            post(plugins::publish_market_plugin),
        )
        .route("/api/plugins/runtimes", get(plugins::list_plugin_runtimes))
        .route(
            "/api/plugins/runtimes/{name}/ensure",
            post(plugins::ensure_plugin_runtime),
        )
        .route(
            "/api/plugins/{id}",
            get(plugins::get_plugin).delete(plugins::remove_plugin),
        )
        .route("/api/plugins/{id}/status", get(plugins::get_plugin_status))
        .route(
            "/api/plugins/{id}/config",
            put(plugins::update_plugin_config).post(plugins::update_plugin_config),
        )
        .route("/api/plugins/{id}/rpc", post(plugins::call_plugin_rpc))
        .route(
            "/api/plugins/{id}/net/fetch",
            post(plugins::proxy_plugin_net_fetch),
        )
        .route(
            "/api/plugins/{id}/credentials",
            get(plugins::list_plugin_credentials).post(plugins::upsert_plugin_credential),
        )
        .route(
            "/api/plugins/{id}/credentials/{cred_id}",
            delete(plugins::delete_plugin_credential),
        )
        .route(
            "/api/plugins/{id}/runtime/credentials/{cred_id}/resolve",
            post(plugins::resolve_plugin_runtime_credential),
        )
        .route(
            "/api/plugins/{id}/mesh/nodes",
            get(plugins::list_plugin_mesh_nodes),
        )
        .route(
            "/api/plugins/{id}/runtime/mesh/forward",
            post(plugins::open_plugin_runtime_mesh_forward),
        )
        .route(
            "/api/plugins/{id}/runtime/mesh/capture-sink",
            get(plugins::get_plugin_runtime_mesh_capture_sink)
                .post(plugins::set_plugin_runtime_mesh_capture_sink),
        )
        .route(
            "/api/plugins/{id}/runtime/status",
            get(plugins::get_plugin_runtime_status),
        )
        .route(
            "/api/plugins/{id}/runtime/restart",
            post(plugins::restart_plugin_runtime),
        )
        .route(
            "/api/plugins/{id}/runtime-location",
            get(plugins::get_plugin_runtime_location).put(plugins::put_plugin_runtime_location),
        )
        .route(
            "/api/plugins/external-skills/inspect",
            post(plugins::inspect_direct_external_skills),
        )
        .route(
            "/api/plugins/external-skills/install",
            post(plugins::install_direct_external_skills),
        )
        .route(
            "/api/plugins/external-skills/uninstall",
            post(plugins::uninstall_direct_external_skills),
        )
        .route(
            "/api/plugins/{id}/external-skills",
            get(plugins::get_plugin_external_skills),
        )
        .route(
            "/api/plugins/{id}/external-skills/install",
            post(plugins::install_plugin_external_skills),
        )
        .route(
            "/api/plugins/{id}/external-skills/uninstall",
            post(plugins::uninstall_plugin_external_skills),
        )
        .route("/api/plugins/publish", get(plugins::get_app_gateway_status))
        .route("/api/plugins/hub-market", get(plugins::list_hub_market_apps))
        .route(
            "/api/plugins/{id}/publish",
            get(plugins::get_plugin_publish)
                .put(plugins::put_plugin_publish)
                .delete(plugins::delete_plugin_publish),
        )
        .route(
            "/api/plugins/{id}/publish/market",
            post(plugins::submit_plugin_hub_market).delete(plugins::withdraw_plugin_hub_market),
        )
        .route(
            "/api/plugins/{id}/publish/package",
            post(plugins::upload_plugin_hub_package),
        )
        .route(
            "/api/plugins/{id}/publish/package/{pkg_id}",
            delete(plugins::withdraw_plugin_hub_package),
        )
        // Unified Astmora Sync Protocol v1 (State Sync + FS Sync + Resumable Large-File Xfer)
        .route(
            "/api/sync/v1/state/exchange",
            post(crate::sync::http::state_exchange),
        )
        .route(
            "/api/sync/v1/state/{namespace}",
            get(crate::sync::http::state_list_namespace),
        )
        .route(
            "/api/sync/v1/events",
            get(crate::sync::http::stream_sync_events),
        )
        .route(
            "/api/sync/v1/fs/{scope}/diff",
            post(crate::sync::http::fs_diff),
        )
        .route(
            "/api/sync/v1/fs/{scope}/batch-pull",
            post(crate::sync::http::fs_batch_pull),
        )
        .route(
            "/api/sync/v1/fs/{scope}/batch-push",
            post(crate::sync::http::fs_batch_push).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route(
            "/api/sync/v1/fs/{scope}/ack",
            post(crate::sync::http::fs_ack),
        )
        .route(
            "/api/sync/v1/fs/xfer/{ticket_id}",
            get(crate::sync::http::fs_xfer_download)
                .put(crate::sync::http::fs_xfer_upload)
                .layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/api/plugins/{id}/module", get(plugins::get_plugin_ui_module))
        .route("/api/plugins/{id}/pack", get(plugins::get_plugin_pack))
        .route("/api/plugins/{id}/ui", get(plugins::get_plugin_ui_bundle))
        .route(
            "/api/plugins/{id}/ui/{*asset_path}",
            get(plugins::get_plugin_ui_asset),
        )
        .route(
            "/api/plugins/{id}/app",
            any(plugins::proxy_plugin_app_root).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/api/plugins/{id}/app/",
            any(plugins::proxy_plugin_app_root).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/api/plugins/{id}/app/{*rest}",
            any(plugins::proxy_plugin_app).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route("/api/plugins/{id}/data", get(plugins::list_plugin_data))
        .route(
            "/api/plugins/{id}/data/{*key}",
            get(plugins::get_plugin_data)
                .put(plugins::put_plugin_data)
                .delete(plugins::delete_plugin_data),
        )
}

pub(super) fn control_and_live_routes() -> Router<AppState> {
    Router::new()
        // Native Astmora Control (cross-device hardware H.264 streaming & remote input over /astmora/control/1)
        .route("/api/control/devices", get(control::list_devices))
        .route(
            "/api/control/devices/{id}/invoke",
            post(control::invoke_device),
        )
        .route(
            "/api/control/devices/{id}/rdp-tunnel",
            post(control::open_rdp_tunnel),
        )
        .route(
            "/api/control/devices/{id}/screen/stream",
            get(control::screen_stream_ws),
        )
        .route(
            "/api/control/mobile-uplink/{stream_id}",
            get(control::mobile_uplink_ws),
        )
        .route(
            "/api/control/trusted-peers",
            get(control::list_trusted_peers),
        )
        .route(
            "/api/control/trusted-peers/{node_id}",
            delete(control::revoke_trusted_peer),
        )
        // Standalone Invite-Code Remote Control (Dual Invites + Zero Mesh Discovery)
        .route(
            "/api/control/invites",
            get(control::get_control_invites).patch(control::update_control_invite),
        )
        .route(
            "/api/control/invites/refresh",
            post(control::refresh_control_invite),
        )
        .route("/api/control/events", get(control::control_events_sse))
        .route(
            "/api/control/connect-code",
            post(control::connect_control_by_code),
        )
        .route("/api/control/sessions", get(control::list_control_sessions))
        .route(
            "/api/control/sessions/{session_id}",
            delete(control::close_control_session),
        )
        .route(
            "/api/control/sessions/{session_id}/invoke",
            post(control::invoke_control_session),
        )
        .route(
            "/api/control/sessions/{session_id}/screen/stream",
            get(control::control_session_stream_ws),
        )
        // Astmora Live real-time control, 4-mode arbiter, overlay drawings, Confirm Pill & Six-Clocks
        .route("/api/live-control/state", get(live_control::get_state))
        .route("/api/live-control/mode", post(live_control::set_mode))
        .route(
            "/api/live-control/command",
            post(live_control::execute_command),
        )
        .route("/api/live-control/draw", post(live_control::draw_overlay))
        .route(
            "/api/live-control/confirm/{confirm_id}",
            post(live_control::resolve_confirm),
        )
        .route(
            "/api/live-control/emergency-stop",
            post(live_control::emergency_stop),
        )
        .route("/api/live-control/metrics", get(live_control::get_metrics))
        .route("/api/live-control/ws", get(live_control::live_ws))
        .route(
            "/api/live-control/proactive-trigger",
            post(live_control::trigger_proactive_dialogue),
        )
        .route("/api/live-control/plan", post(live_control::plan_live))
        .route(
            "/api/live-control/realtime/ws",
            get(live_control::realtime_ws),
        )
        .route(
            "/api/live-control/private-mode",
            get(live_control::get_private_mode).post(live_control::set_private_mode),
        )
        .route(
            "/api/live-control/app-notes",
            get(live_control::list_app_notes).post(live_control::add_app_note),
        )
        .route(
            "/api/live-control/app-notes/{app}",
            delete(live_control::delete_app_notes),
        )
        .route("/api/live-control/macros", get(live_control::list_macros))
        .route(
            "/api/live-control/macros/distill",
            post(live_control::distill_macro),
        )
        .route(
            "/api/live-control/macros/run-heal",
            post(live_control::run_macro_heal),
        )
        .route("/api/live-control/bench", post(live_control::run_benchmark))
        .route(
            "/api/live-control/motor/status",
            get(live_control::get_motor_status),
        )
        .route(
            "/api/live-control/motor/step",
            post(live_control::step_motor),
        )
        .route(
            "/api/live-control/motor/run",
            post(live_control::run_motor),
        )
        .route(
            "/api/live-control/motor/stop",
            post(live_control::stop_motor),
        )
        .route(
            "/api/live-control/text-screen/status",
            get(live_control::get_text_screen_status),
        )
        .route(
            "/api/live-control/text-screen/start",
            post(live_control::start_text_screen),
        )
        .route(
            "/api/live-control/text-screen/stop",
            post(live_control::stop_text_screen),
        )
        .route(
            "/api/live-control/text-screen/scan",
            post(live_control::scan_text_screen_now),
        )
        .route(
            "/api/live-control/text-screen/history",
            get(live_control::get_text_screen_history),
        )
        .route(
            "/api/live-control/text-screen/stream",
            get(live_control::stream_text_screen),
        )
}

pub(super) fn channels_devices_and_ota_routes() -> Router<AppState> {
    Router::new()
        // WeChat OpeniLink configurable binding table (open_id <-> agent_id <-> device)
        .route(
            "/api/openilink/bindings",
            get(openilink::list_bindings).post(openilink::upsert_binding),
        )
        .route(
            "/api/openilink/bindings/{open_id}",
            get(openilink::get_binding).delete(openilink::delete_binding),
        )
        // WeCom (企业微信) AI Bot multi-bot long-connection channel, file I/O & routing table
        .route("/api/wecom/status", get(wecom::get_status))
        .route(
            "/api/wecom/config",
            put(wecom::update_config).post(wecom::update_config),
        )
        .route("/api/wecom/reconnect", post(wecom::reconnect))
        .route("/api/wecom/send", post(wecom::send_message))
        .route("/api/wecom/send-file", post(wecom::send_file))
        .route("/api/wecom/bots", get(wecom::list_bots).post(wecom::create_bot))
        .route(
            "/api/wecom/bots/{id}",
            get(wecom::get_bot)
                .put(wecom::update_bot)
                .post(wecom::update_bot)
                .delete(wecom::delete_bot),
        )
        .route("/api/wecom/bots/{id}/reconnect", post(wecom::reconnect_bot))
        .route("/api/wecom/bots/{id}/send", post(wecom::send_message_for_bot))
        .route(
            "/api/wecom/bots/{id}/send-file",
            post(wecom::send_file_for_bot),
        )
        .route(
            "/api/wecom/bots/{id}/bindings",
            get(wecom::list_bot_bindings).post(wecom::upsert_bot_binding),
        )
        .route(
            "/api/wecom/bots/{id}/bindings/{chat_key}",
            delete(wecom::delete_bot_binding),
        )
        .route(
            "/api/wecom/bindings",
            get(wecom::list_bindings).post(wecom::upsert_binding),
        )
        .route(
            "/api/wecom/bindings/{chat_key}",
            get(wecom::get_binding).delete(wecom::delete_binding),
        )
        // Unified multi-channel gateway (WeChat OpeniLink, WeCom callback, Feishu, Telegram, Webhook)
        .route(
            "/api/channels",
            get(channels::list_channels).post(channels::create_channel),
        )
        .route(
            "/api/channels/bindings",
            get(channels::list_bindings).post(channels::upsert_binding),
        )
        .route(
            "/api/channels/bindings/{id}",
            delete(channels::delete_binding),
        )
        .route(
            "/api/channels/wecom/{id}/webhook",
            get(channels::wecom_webhook_get).post(channels::wecom_webhook_post),
        )
        .route(
            "/api/channels/feishu/{id}/webhook",
            post(channels::feishu_webhook_post),
        )
        .route(
            "/api/channels/webhook/{id}/inbound",
            post(channels::generic_webhook_inbound),
        )
        .route(
            "/api/channels/{id}",
            get(channels::get_channel)
                .put(channels::update_channel)
                .delete(channels::delete_channel),
        )
        .route("/api/channels/{id}/toggle", post(channels::toggle_channel))
        .route(
            "/api/channels/{id}/restart",
            post(channels::restart_channel),
        )
        .route("/api/channels/{id}/test", post(channels::test_channel))
        .route(
            "/api/channels/{id}/wechat/qr",
            get(channels::get_wechat_qr).post(channels::start_wechat_qr),
        )
        .route(
            "/api/channels/{id}/wechat/logout",
            post(channels::logout_wechat),
        )
        // Unified Device & Work Client Registry (native /ws clients + Mesh nodes)
        .route("/api/devices", get(devices::list_devices))
        .route(
            "/api/devices/{id}/lock",
            get(device_locks::get_device_lock)
                .post(device_locks::acquire_device_lock)
                .delete(device_locks::release_device_lock),
        )
        .route("/api/devices/{id}/status", get(devices::get_device_status))
        .route(
            "/api/devices/{id}",
            post(devices::rename_device).delete(devices::forget_device),
        )
        .route("/api/clients", get(list_clients))
        .route("/api/clients/{id}", delete(devices::forget_client))
        .route("/api/clients/{id}/work", put(devices::set_work_client))
        .route("/api/work-client", delete(devices::clear_work_client))
        .route("/api/clients/{id}/files", get(files::list_client_files))
        .route(
            "/api/clients/{id}/files/preview",
            get(files::preview_client_file),
        )
        .route(
            "/api/clients/{id}/files/text",
            post(files::save_client_text_file),
        )
        .route(
            "/api/clients/{id}/files/download",
            get(files::download_client_file),
        )
        .route(
            "/api/clients/{id}/files/content",
            get(files::download_client_file),
        )
        .route(
            "/api/clients/{id}/files/upload",
            post(files::upload_client_file),
        )
        .route(
            "/api/clients/{id}/files/trash",
            post(files::trash_client_file),
        )
        .route(
            "/api/clients/{id}/files/mkdir",
            post(files::mkdir_client_file),
        )
        .route(
            "/api/clients/{id}/files/create",
            post(files::create_client_file),
        )
        .route(
            "/api/clients/{id}/files/rename",
            post(files::rename_client_file),
        )
        .route(
            "/api/clients/{id}/files/copy",
            post(files::copy_client_file),
        )
        // CLI & Android OTA distribution
        .route("/install.sh", get(install::install_sh))
        .route("/install.ps1", get(install::install_ps1))
        .route("/install/astmora", get(install::cli_linux_download))
        .route("/install/astmora.sha256", get(install::cli_linux_sha256))
        .route("/install/astmora.exe", get(install::cli_windows_download))
        .route(
            "/install/astmora.exe.sha256",
            get(install::cli_windows_sha256),
        )
        .route(
            "/install/astmora.apk.json",
            get(install::android_update_manifest),
        )
        .route("/install/astmora.apk", get(install::android_apk_download))
}

