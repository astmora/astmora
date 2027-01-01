use axum::{
    extract::DefaultBodyLimit,
    routing::{any, delete, get, patch, post, put},
    Router,
};

use super::{
    agents::*, audio, billing, board, browser, bus, chat::*, config, credentials, daemon, files,
    hub_meta::*, llm, mcp_bridge, memory_ops::*, mesh, password_manager, plugins,
    runtime_overview, schedules::*, security, sessions::*, system::*, system_updates, terminal,
    triggers, voice, web_access, ws, AppState,
};

pub(super) fn system_and_browser_routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/metrics", get(prometheus_metrics))
        // Friendly root pointer on the API port: browsers landing on the API listener
        // get a JSON hint instead of a bare 404 (Web UI lives on the Web Access listener).
        .route("/", get(api_root_hint))
        // Agent-isolated Chromium CDP Built-in Workbench Browser + Local/LAN Preview Serving
        .route("/api/browser/profiles", get(browser::list_browser_profiles))
        .route("/api/browser/state", get(browser::get_browser_state))
        .route("/api/browser/open", post(browser::open_browser_url))
        .route(
            "/api/browser/tabs/{id}/activate",
            post(browser::activate_browser_tab),
        )
        .route("/api/browser/tabs/{id}", delete(browser::close_browser_tab))
        .route("/api/browser/navigate", post(browser::navigate_browser))
        .route("/api/browser/resize", post(browser::resize_browser))
        .route(
            "/api/browser/inspect",
            post(browser::inspect_browser_element),
        )
        .route("/api/browser/logs", get(browser::get_browser_logs))
        .route("/api/browser/control", post(browser::set_browser_control))
        .route("/api/browser/backend", post(browser::set_browser_backend))
        .route("/api/browser/policy", post(browser::set_browser_policy))
        .route("/api/browser/context", post(browser::capture_browser_context))
        .route(
            "/api/browser/leases",
            get(browser::list_browser_leases).post(browser::grant_browser_lease),
        )
        .route("/api/browser/leases/{id}", delete(browser::revoke_browser_lease))
        .route(
            "/api/browser/approvals/{id}",
            post(browser::resolve_browser_approval),
        )
        .route("/api/browser/stream", get(browser::browser_stream_ws))
        .route(
            "/api/browser/native-bridge",
            get(browser::browser_native_bridge_ws),
        )
        // Built-in Zero-Leak Password Manager for Managed Chromium CDP
        .route(
            "/api/browser/passwords/matches",
            get(password_manager::get_browser_password_matches),
        )
        .route(
            "/api/browser/passwords/detect-form",
            post(password_manager::detect_browser_login_form),
        )
        .route(
            "/api/browser/passwords/fill",
            post(password_manager::fill_browser_password),
        )
        .route(
            "/api/browser/passwords/save-current",
            post(password_manager::save_browser_current_password),
        )
        .route(
            "/api/browser/passwords/fill-generated",
            post(password_manager::fill_generated_browser_password),
        )
        .route("/api/preview/fs/{*path}", get(browser::serve_preview_fs))
        .route(
            "/api/preview/proxy/{port}",
            any(browser::proxy_localhost_root),
        )
        .route(
            "/api/preview/proxy/{port}/",
            any(browser::proxy_localhost_root),
        )
        .route(
            "/api/preview/proxy/{port}/{*rest}",
            any(browser::proxy_localhost_path),
        )
        .route("/api/runtime/status", get(runtime_status))
        .route(
            "/api/runtime/overview",
            get(runtime_overview::get_runtime_overview),
        )
        .route(
            "/api/runtime/session-traces",
            get(runtime_overview::get_session_traces),
        )
        .route("/api/runtime/drain", post(set_runtime_drain))
        // Security Policy, OS Sandbox Status & Interactive Tool Approvals
        .route(
            "/api/security/policy",
            get(security::get_security_policy).put(security::update_security_policy),
        )
        .route(
            "/api/security/policy/reload",
            post(security::reload_security_policy),
        )
        // Unified Config Center (SQLite persisted + startup/runtime env injection)
        .route(
            "/api/config",
            get(config::list_config)
                .put(config::upsert_config_item)
                .post(config::upsert_config_item),
        )
        .route("/api/config/batch", post(config::batch_upsert_config))
        .route("/api/config/export", get(config::export_config))
        .route("/api/config/{key}", delete(config::delete_config_item))
        // Opt-in Web Access gate (disabled by default; controlled only from loopback CLI/TUI/Desktop)
        .route(
            "/api/web-access",
            get(web_access::get_web_access)
                .put(web_access::update_web_access)
                .post(web_access::update_web_access),
        )
        .route(
            "/api/web-access/sessions",
            get(web_access::list_web_access_sessions)
                .delete(web_access::revoke_all_web_access_sessions),
        )
        .route(
            "/api/web-access/sessions/{id}",
            delete(web_access::revoke_web_access_session),
        )
        // Daemon Identity, Multi-Route Manifest, QR Pairing & Remote Auth
        .route("/api/daemon/info", get(daemon::get_daemon_info))
        .route(
            "/api/daemon/auth",
            put(daemon::update_daemon_auth).post(daemon::update_daemon_auth),
        )
        .route("/api/pair/create", post(daemon::create_pairing_ticket))
        .route("/api/pair/exchange", post(daemon::exchange_pairing_code))
        .route("/api/pair/devices", get(daemon::list_paired_devices))
        .route(
            "/api/pair/devices/{id}",
            delete(daemon::revoke_paired_device),
        )
        // Account Auth Gate & Astmora Hub Identity (Email OTP / Register / Password / Google & GitHub OAuth)
        .route("/api/auth/status", get(mesh::get_auth_status))
        .route("/api/auth/providers", get(mesh::get_auth_providers))
        // Dual-Edition Billing & Entitlements (Personal SaaS Free-All / Subscription Switch)
        .route("/api/billing/status", get(billing::get_billing_status))
        .route("/api/billing/checkout", post(billing::post_billing_checkout))
}


pub(super) fn credentials_and_autonomy_routes() -> Router<AppState> {
    Router::new()
        // Encrypted External-System Credential Vault, Interactive Fill Prompts & Audit Logs
        .route(
            "/api/credentials",
            get(credentials::list_credentials).post(credentials::create_credential),
        )
        .route(
            "/api/credentials/audit",
            get(credentials::list_all_audit_logs),
        )
        .route(
            "/api/credentials/requests",
            get(credentials::list_credential_requests),
        )
        .route(
            "/api/credentials/requests/{id}/submit",
            post(credentials::submit_credential_request),
        )
        .route(
            "/api/credentials/requests/{id}/cancel",
            post(credentials::cancel_credential_request),
        )
        .route(
            "/api/credentials/{id}",
            get(credentials::get_credential)
                .put(credentials::update_credential)
                .delete(credentials::delete_credential),
        )
        .route(
            "/api/credentials/{id}/reveal",
            post(credentials::reveal_credential),
        )
        .route(
            "/api/credentials/{id}/test",
            post(credentials::test_credential),
        )
        .route(
            "/api/credentials/{id}/audit",
            get(credentials::list_credential_audit_logs),
        )
        .route(
            "/api/credentials/{id}/totp",
            get(password_manager::get_credential_totp),
        )
        .route(
            "/api/credentials/import-csv",
            post(password_manager::import_credentials_csv),
        )
        .route("/api/security/approvals", get(security::list_approvals))
        .route(
            "/api/security/approvals/{id}/resolve",
            post(security::resolve_approval),
        )
        .route("/api/security/reviews", get(security::list_reviews))
        .route("/api/security/reviews/{id}", get(security::get_review))
        // Workbench L0-L3 Attention Bus & Interactive Choice Cards (`ask_choice`)
        .route("/api/choices", get(bus::list_choices))
        .route("/api/choices/{id}/answer", post(bus::answer_choice))
        .route("/api/choices/{id}/cancel", post(bus::cancel_choice))
        .route("/api/service-notices", get(bus::list_service_notices))
        .route(
            "/api/service-notices/read",
            post(bus::mark_service_notices_read),
        )
        .route(
            "/api/service-notices/clear",
            post(bus::clear_service_notices),
        )
        .route(
            "/api/service-notices/{id}",
            delete(bus::delete_service_notice),
        )
        // Intelligence Hub balanced gatekeeper policy & decision ledger
        .route(
            "/api/hub/gatekeeper",
            get(crate::hub_control::http::get_gatekeeper)
                .put(crate::hub_control::http::update_gatekeeper),
        )
        .route(
            "/api/hub/autonomy",
            get(crate::hub_control::http::get_hub_autonomy)
                .put(crate::hub_control::http::update_hub_autonomy),
        )
        .route(
            "/api/hub/autonomy/pulse",
            post(crate::hub_control::http::pulse_hub_autonomy),
        )
        .route(
            "/api/hub/decisions",
            get(crate::hub_control::http::list_decisions),
        )
        .route(
            "/api/hub/brains",
            get(crate::hub_control::http::get_hub_brains),
        )
        .route(
            "/api/hub/brains/{id}/stop",
            post(crate::hub_control::http::stop_hub_brain),
        )
        .route(
            "/api/hub/directives",
            get(crate::hub_control::http::list_directives)
                .post(crate::hub_control::http::create_directive),
        )
        .route(
            "/api/hub/directives/{id}/cancel",
            post(crate::hub_control::http::cancel_directive),
        )
        .route(
            "/api/hub/inbox",
            get(crate::hub_control::http::list_main_inbox),
        )
        .route(
            "/api/hub/feedback",
            get(crate::hub_control::http::list_feedback)
                .post(crate::hub_control::http::submit_feedback),
        )
        .route(
            "/api/hub/feedback-group/poll",
            post(crate::hub_control::http::poll_feedback_group),
        )
        // Unified Plugin Control Plane & Marketplace (APP/1.0)
        .route("/api/plugins", get(plugins::list_plugins))
        .route("/api/plugins/events", get(plugins::stream_plugin_events))
        .route("/api/plugins/skill", post(plugins::upsert_skill_plugin))
        .route(
            "/api/plugins/local-modules/sync",
            post(plugins::sync_local_native_module),
        )
        .route(
            "/api/plugins/local-modules/{id}",
            get(plugins::get_local_native_module),
        )
        .route(
            "/api/plugins/sync/catalog",
            get(plugins::get_plugin_sync_catalog),
        )
        .route(
            "/api/plugins/sync/kv",
            post(plugins::sync_plugin_kv).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/api/plugins/sync/credentials",
            post(plugins::sync_plugin_credentials).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/api/plugins/sync/files/{id}",
            post(plugins::sync_plugin_data_files).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/api/plugins/sync/peer",
            post(plugins::configure_plugin_peer_sync),
        )
        .route(
            "/api/plugins/sync/status",
            get(plugins::get_plugin_peer_sync_status),
        )
        .route(
            "/api/plugins/external",
            post(plugins::register_external_plugin),
        )
        .route(
            "/api/plugins/external/{id}/refresh",
            post(plugins::refresh_external_plugin),
        )
        .route(
            "/api/plugins/external/{id}/events",
            post(crate::autonomy::http::ingest_external_plugin_event),
        )
        .route(
            "/api/plugins/external/{id}",
            delete(plugins::remove_external_plugin),
        )
        // Astmora Autonomy v3: Unified 3-Lane Job Queues, Homeostasis Sensor, Hub Evolution & Fitness
        .route(
            "/api/autonomy/overview",
            get(crate::autonomy::http::get_autonomy_overview),
        )
        .route(
            "/api/autonomy/fitness",
            get(crate::autonomy::http::get_autonomy_fitness),
        )
        .route(
            "/api/autonomy/genes",
            get(crate::autonomy::http::list_autonomy_genes),
        )
        .route(
            "/api/autonomy/genes/{id}/rollback",
            post(crate::autonomy::http::rollback_autonomy_gene),
        )
        .route(
            "/api/autonomy/evolution/runs",
            get(crate::autonomy::http::list_evolution_runs),
        )
        .route(
            "/api/autonomy/evolution/run",
            post(crate::autonomy::http::trigger_evolution_run),
        )
        .route(
            "/api/autonomy/evolution/opportunities",
            get(crate::autonomy::http::get_evolution_opportunities),
        )
        .route(
            "/api/autonomy/evolution/trace",
            get(crate::autonomy::http::get_evolution_trace),
        )
        .route(
            "/api/autonomy/evolution/apply-gene",
            post(crate::autonomy::http::apply_evolution_gene),
        )
        .route(
            "/api/autonomy/evolution/patrol",
            post(crate::autonomy::http::trigger_backbrain_patrol),
        )
        .route(
            "/api/autonomy/proposals",
            get(crate::autonomy::http::list_evolution_proposals)
                .post(crate::autonomy::http::submit_evolution_proposal),
        )
        .route(
            "/api/autonomy/proposals/{id}/approve",
            post(crate::autonomy::http::approve_evolution_proposal),
        )
        .route(
            "/api/autonomy/proposals/{id}/dismiss",
            post(crate::autonomy::http::dismiss_evolution_proposal),
        )
        .route(
            "/api/autonomy/proposals/{id}/verify",
            post(crate::autonomy::http::verify_evolution_proposal),
        )
        .route(
            "/api/autonomy/companion/reach-out",
            post(crate::autonomy::http::trigger_companion_reach_out),
        )
        .route(
            "/api/autonomy/companion/weather",
            get(crate::autonomy::http::get_companion_weather),
        )
        .route(
            "/api/queues",
            get(crate::autonomy::http::list_queues).post(crate::autonomy::http::enqueue_queue_job),
        )
        .route(
            "/api/queues/stats",
            get(crate::autonomy::http::get_queue_stats),
        )
        .route(
            "/api/queues/{id}",
            get(crate::autonomy::http::get_queue_job),
        )
        .route(
            "/api/queues/{id}/promote",
            post(crate::autonomy::http::promote_queue_job),
        )
        .route(
            "/api/queues/{id}/requeue",
            post(crate::autonomy::http::requeue_queue_job),
        )
        .route(
            "/api/queues/{id}/cancel",
            post(crate::autonomy::http::cancel_queue_job),
        )
}


pub(super) fn llm_and_agent_routes() -> Router<AppState> {
    Router::new()
        // LLM API & ACP routes (mounted from http::llm)
        .route("/api/llm/catalog", get(llm::catalog))
        .route(
            "/api/llm/providers",
            get(llm::list_providers).post(llm::upsert_provider),
        )
        .route("/api/llm/providers/{id}", delete(llm::delete_provider))
        .route(
            "/api/llm/providers/{id}/enabled",
            patch(llm::set_provider_enabled),
        )
        .route(
            "/api/llm/providers/{id}/oauth/logout",
            post(llm::logout_provider_oauth),
        )
        .route(
            "/api/llm/providers/oauth/openai/start",
            post(llm::start_openai_oauth),
        )
        .route(
            "/api/llm/providers/oauth/openai/status/{flow_id}",
            get(llm::openai_oauth_status),
        )
        .route(
            "/api/llm/providers/oauth/openai/complete",
            post(llm::complete_openai_oauth),
        )
        .route(
            "/api/llm/providers/oauth/openai/cancel/{flow_id}",
            post(llm::cancel_openai_oauth),
        )
        .route("/api/llm/providers/scan", post(llm::scan_providers))
        .route("/api/llm/providers/probe", post(llm::probe_provider))
        .route("/api/llm/providers/test", post(llm::test_provider))
        .route(
            "/api/llm/models",
            get(llm::list_models).post(llm::upsert_model),
        )
        .route("/api/llm/models/{id}", delete(llm::delete_model))
        // Task #81: model capability groups (same-group-first failover management)
        .route(
            "/api/llm/model-groups",
            get(llm::list_model_groups).post(llm::upsert_model_group),
        )
        .route(
            "/api/llm/model-groups/{id}",
            delete(llm::delete_model_group),
        )
        .route("/api/llm/complete", post(llm::complete))
        .route("/api/llm/acp/agents", get(llm::list_acp_agents))
        .route(
            "/api/llm/acp/agents/{id}/probe",
            get(llm::probe_acp_agent).post(llm::probe_acp_agent),
        )
        .route("/api/llm/acp/agents/{id}/turn", post(llm::acp_turn))
        .route("/api/mcp/{agent_id}", post(mcp_bridge::handle_mcp_bridge))
        .route("/api/llm/calls", get(llm::list_calls))
        // Local / Remote OpenAI-compatible Audio ASR & TTS proxy + Hub Voice Conversation WS
        .route("/api/audio/status", get(audio::status))
        .route("/api/audio/stream", get(audio::stream))
        .route("/api/audio/speech", post(audio::speech))
        .route("/api/audio/voices", get(audio::voices))
        .route(
            "/api/robot/profile",
            get(audio::get_robot_profile).post(audio::set_robot_profile),
        )
        .route("/api/audio/voiceprint", get(audio::voiceprint_status))
        .route(
            "/api/audio/voiceprint/settings",
            put(audio::voiceprint_update_settings),
        )
        .route(
            "/api/audio/voiceprint/enroll",
            post(audio::voiceprint_enroll)
                .layer(DefaultBodyLimit::max(audio::MAX_AUDIO_UPLOAD_BYTES)),
        )
        .route(
            "/api/audio/voiceprint/verify",
            post(audio::voiceprint_verify)
                .layer(DefaultBodyLimit::max(audio::MAX_AUDIO_UPLOAD_BYTES)),
        )
        .route(
            "/api/audio/voiceprint/{profile_id}",
            delete(audio::voiceprint_delete),
        )
        .route(
            "/api/audio/transcriptions",
            post(audio::transcribe)
                .layer(DefaultBodyLimit::max(audio::MAX_AUDIO_UPLOAD_BYTES)),
        )
        .route("/api/voice/session", get(voice::session))
        .route("/api/voice/calls", post(voice::initiate_call))
        .route("/api/voice/calls/active", get(voice::list_active_calls))
        .route("/api/voice/calls/{call_id}/respond", post(voice::respond_call))
        // Live runtime event bus SSE & WebSocket bridge (web, desktop, Android, CLI)
        .route("/api/events", get(stream_events_sse))
        .route("/ws", get(ws::ws_handler))
        // Interactive Workbench PTY Terminal (WebSocket + REST session management)
        .route("/api/terminal/sessions", get(terminal::list_sessions))
        .route(
            "/api/terminal/sessions/{term_id}",
            delete(terminal::delete_terminal_session),
        )
        .route("/api/terminal/ws", get(terminal::terminal_ws))
        // Agent & Session routes (hot files)
        .route("/api/agent", get(list_agents).post(create_agent))
        .route("/api/agent/models", get(list_agent_models))
        .route("/api/agent/{id}", get(get_agent).delete(retire_agent))
        .route("/api/agent/{id}/archive", post(archive_agent))
        .route("/api/agent/{id}/unarchive", post(unarchive_agent))
        .route("/api/projects/teams", get(list_project_teams))
        .route("/api/projects/provision-team", post(provision_project_team))
        .route("/api/projects/{slug}/archive", post(archive_project_team))
        .route(
            "/api/projects/{slug}/unarchive",
            post(unarchive_project_team),
        )
        .route(
            "/api/agent/{id}/avatar",
            get(get_agent_avatar)
                .post(upload_agent_avatar)
                .delete(delete_agent_avatar)
                .layer(DefaultBodyLimit::max(6 * 1024 * 1024)),
        )
        .route("/api/agent/{id}/model", post(update_agent_model))
        .route(
            "/api/agent/{id}/reasoning-effort",
            post(update_agent_reasoning_effort),
        )
        .route(
            "/api/agent/{id}/empowerment",
            post(update_agent_empowerment),
        )
        .route("/api/agent/{id}/trigger", put(update_agent_trigger))
        .route(
            "/api/agent/{id}/guide",
            get(get_agent_guide).put(put_agent_guide),
        )
        .route("/api/agent/{id}/schedules", get(list_agent_schedules))
        .route("/api/agent/{id}/chat", post(agent_chat_sse))
        .route("/api/agent/{id}/steer", post(steer_agent))
        .route("/api/agent/{id}/stop", post(stop_agent))
        .route("/api/agent/{id}/forks", get(list_agent_forks))
        .route(
            "/api/agent/{id}/sessions",
            get(list_sessions).post(create_session),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}",
            get(get_session).delete(close_session),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/engine",
            put(update_session_engine),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/retire",
            post(retire_session),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/target",
            put(update_session_target),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/context",
            get(get_session_context),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/trace",
            get(get_session_trace),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/stream",
            get(agent_session_stream_resume),
        )
        .route(
            "/api/agent/{id}/sessions/{session_id}/export-replay",
            post(export_session_replay),
        )
        // Git Worktrees & Turn File Checkpoints (`/rewind`)
        .route("/api/worktrees", get(list_worktrees))
        .route("/api/worktrees/{id}/diff", get(get_worktree_diff))
        .route("/api/worktrees/{id}/merge", post(merge_worktree))
        .route("/api/worktrees/{id}/discard", post(discard_worktree))
        .route("/api/agent/{id}/checkpoints", get(list_agent_checkpoints))
        .route(
            "/api/agent/{id}/checkpoints/{checkpoint_id}/diff",
            get(get_agent_checkpoint_diff),
        )
        .route("/api/agent/{id}/rewind", post(rewind_agent_checkpoint))
        .route("/api/agent/{id}/rewind/undo", post(undo_agent_rewind))
}

pub(super) fn files_schedules_and_ops_routes() -> Router<AppState> {
    Router::new()
        // Sandboxed workspace file browser/editor/upload/trash/crud routes for the workbench UI
        .route("/api/files", get(files::list_files))
        .route("/api/files/preview", get(files::preview_file))
        .route("/api/files/text", post(files::save_text_file))
        .route(
            "/api/files/upload",
            post(files::upload_file).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route("/api/files/upload/init", post(files::init_chunked_upload))
        .route(
            "/api/files/upload/chunk",
            put(files::put_upload_chunk).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/api/files/upload/complete",
            post(files::complete_chunked_upload),
        )
        .route(
            "/api/files/upload/{upload_id}",
            delete(files::abort_chunked_upload),
        )
        .route("/api/files/fetch-url", post(files::fetch_url_to_workspace))
        .route("/api/files/download", get(files::download_file))
        .route("/api/files/content", get(files::download_file))
        .route(
            "/api/files/trash",
            get(files::list_trash).post(files::trash_file),
        )
        .route("/api/files/trash/restore", post(files::restore_trash))
        .route("/api/files/trash/delete", post(files::delete_trash_item))
        .route("/api/files/trash/empty", post(files::empty_trash))
        .route("/api/files/mkdir", post(files::mkdir_file))
        .route("/api/files/create", post(files::create_file))
        .route("/api/files/rename", post(files::rename_file))
        .route("/api/files/copy", post(files::copy_file))
        .route("/api/files/batch", post(files::batch_file_ops))
        .route("/api/files/search", get(files::search_files))
        .route("/api/files/virtual", get(files::list_virtual_view))
        .route(
            "/api/files/meta",
            get(files::get_file_meta).put(files::update_file_meta),
        )
        .route(
            "/api/files/lock",
            post(files::acquire_file_lock).delete(files::release_file_lock),
        )
        .route("/api/files/versions", get(files::list_file_versions))
        .route(
            "/api/files/versions/snapshot",
            post(files::snapshot_file_version),
        )
        .route("/api/files/versions/read", get(files::read_file_version))
        .route(
            "/api/files/versions/restore",
            post(files::restore_file_version),
        )
        .route("/api/files/hex", get(files::hex_preview_file))
        .route("/api/files/archive/list", get(files::list_archive_file))
        .route(
            "/api/files/archive/read",
            get(files::read_archive_entry_file),
        )
        .route(
            "/api/files/archive/extract",
            post(files::extract_archive_file),
        )
        .route("/api/files/office/preview", get(files::office_preview_file))
        .route(
            "/api/files/shares",
            get(crate::files_ext::shares::list_shares).post(crate::files_ext::shares::create_share),
        )
        .route(
            "/api/files/shares/{token}",
            delete(crate::files_ext::shares::revoke_share),
        )
        .route(
            "/api/files/webdav/config",
            get(crate::files_ext::webdav::get_webdav_config)
                .put(crate::files_ext::webdav::update_webdav_config),
        )
        // Public controllable share links & upload dropboxes
        .route(
            "/s/{token}",
            get(crate::files_ext::shares::public_share_page),
        )
        .route(
            "/api/public/shares/{token}/meta",
            get(crate::files_ext::shares::public_share_meta),
        )
        .route(
            "/api/public/shares/{token}/verify",
            post(crate::files_ext::shares::public_share_verify),
        )
        .route(
            "/api/public/shares/{token}/list",
            get(crate::files_ext::shares::public_share_list),
        )
        .route(
            "/api/public/shares/{token}/preview",
            get(crate::files_ext::shares::public_share_preview),
        )
        .route(
            "/api/public/shares/{token}/download",
            get(crate::files_ext::shares::public_share_download),
        )
        .route(
            "/api/public/shares/{token}/upload",
            post(crate::files_ext::shares::public_share_upload)
                .layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        // Optional RFC-4918 WebDAV mount endpoint
        .route(
            "/dav",
            any(crate::files_ext::webdav::handle_webdav)
                .layer(DefaultBodyLimit::max(256 * 1024 * 1024)),
        )
        .route(
            "/dav/",
            any(crate::files_ext::webdav::handle_webdav)
                .layer(DefaultBodyLimit::max(256 * 1024 * 1024)),
        )
        .route(
            "/dav/{*path}",
            any(crate::files_ext::webdav::handle_webdav)
                .layer(DefaultBodyLimit::max(256 * 1024 * 1024)),
        )
        // Host-managed autonomous wake-up schedules (SQLite persisted)
        .route("/api/schedules", get(list_schedules).post(create_schedule))
        .route("/api/schedules/{id}", delete(cancel_schedule))
        // Unified Trigger Center (Schedule & External Triggers -> Agent / SystemMethod / Script)
        .route(
            "/api/triggers",
            get(triggers::list_triggers).post(triggers::create_trigger),
        )
        .route("/api/triggers/runs", get(triggers::list_all_trigger_runs))
        .route("/api/triggers/methods", get(triggers::list_trigger_methods))
        .route("/api/triggers/preview-cron", post(triggers::preview_cron))
        .route(
            "/api/triggers/system/{id}/fire",
            post(triggers::fire_system_builtin),
        )
        .route(
            "/api/triggers/hook/{id_or_slug}",
            post(triggers::external_trigger_hook),
        )
        .route(
            "/api/triggers/{id}",
            get(triggers::get_trigger)
                .put(triggers::update_trigger)
                .delete(triggers::delete_trigger),
        )
        .route("/api/triggers/{id}/toggle", post(triggers::toggle_trigger))
        .route("/api/triggers/{id}/fire", post(triggers::fire_trigger))
        .route(
            "/api/triggers/{id}/rotate-secret",
            post(triggers::rotate_trigger_secret),
        )
        .route("/api/triggers/{id}/runs", get(triggers::list_trigger_runs))
        // Hub System Core Management: sessions, tasks, patrol, capabilities
        .route("/api/hub/sessions", get(hub_list_sessions))
        .route("/api/hub/tasks", get(hub_list_tasks).post(hub_create_task))
        .route("/api/hub/tasks/{task_id}", get(hub_get_task))
        .route("/api/hub/patrol", post(hub_patrol))
        .route("/api/hub/direct-links", get(hub_list_direct_links))
        // Window Attention + Schedule Timeline Board (DAG routes retired in favor of /api/tasks)
        .route("/api/board", get(board::get_board))
        // Local Capabilities (Blueprints & MCP)
        .route(
            "/api/capabilities/blueprints",
            get(list_capability_blueprints),
        )
        .route(
            "/api/capabilities/blueprints/{id}",
            get(get_capability_blueprint),
        )
        .route(
            "/api/capabilities/mcp",
            get(list_capability_mcp).post(upsert_capability_mcp),
        )
        .route(
            "/api/capabilities/mcp/{id}",
            patch(patch_capability_mcp).delete(delete_capability_mcp),
        )
        .route(
            "/api/capabilities/mcp/{id}/probe",
            get(probe_capability_mcp).post(probe_capability_mcp),
        )
        // Cold SQLite history & memory recall routes
        .route("/api/agent/{id}/history", get(list_agent_history))
        .route("/api/history/search", get(search_history))
        .route("/api/memories", post(create_or_supersede_memory))
        .route("/api/memories/{id}", delete(forget_core_memory))
        .route("/api/memories/recall", get(recall_memories))
        .route("/api/memories/hot", get(get_hot_memory).put(put_hot_memory))
        .route("/api/memories/stats", get(memory_stats))
        .route("/api/memories/maintenance", post(run_memory_maintenance))
        .route("/api/memories/distill", post(distill_memory_now))
        .route("/api/memories/consolidate", post(consolidate_memory_now))
        // Autonomous Self-Update against astmora-releases
        .route(
            "/api/system/updates/check",
            get(system_updates::check_system_updates),
        )
        .route(
            "/api/system/updates/channel",
            get(system_updates::get_system_update_channel)
                .post(system_updates::set_system_update_channel),
        )
        .route(
            "/api/system/updates/apply",
            post(system_updates::apply_system_update),
        )
        .route(
            "/api/system/updates/rollback",
            post(system_updates::rollback_system_update),
        )
        .route("/api/system/trace-diagnose", get(get_trace_diagnose))
        .route("/api/system/capabilities", get(config::system_capabilities))
}

