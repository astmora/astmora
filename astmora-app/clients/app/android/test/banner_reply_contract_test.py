from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
HOST = (
    ROOT
    / "app/src/main/kotlin/ai/astmora/workbench/ComposeHostActivity.kt"
).read_text(encoding="utf-8")
NOTIFICATION_ROUTE = (
    ROOT
    / "app/src/main/kotlin/ai/astmora/workbench/NotificationRoute.kt"
).read_text(encoding="utf-8")
BRIDGE = (
    ROOT
    / "app/src/main/java/ai/astmora/workbench/AstmoraBridgeService.java"
).read_text(encoding="utf-8")
WORKBENCH_API = (
    ROOT
    / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchApi.kt"
).read_text(encoding="utf-8")
WORKBENCH_ROOT = (
    ROOT
    / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchRoot.kt"
).read_text(encoding="utf-8")
OVERLAY = (
    ROOT
    / "app/src/main/java/ai/astmora/workbench/AstmoraOverlayService.java"
).read_text(encoding="utf-8")


def test_agent_notification_uses_a_new_high_priority_channel() -> None:
    assert 'AGENT_CHANNEL_ID = "astmora_agent_banner_v1"' in BRIDGE
    assert "NotificationManager.IMPORTANCE_HIGH" in BRIDGE
    assert "Notification.CATEGORY_MESSAGE" in BRIDGE
    assert "Notification.PRIORITY_HIGH" in BRIDGE
    assert "Notification.BigTextStyle" in BRIDGE


def test_banner_notification_has_direct_reply_and_stays_out_of_bubbles() -> None:
    assert "RemoteInput.Builder(REPLY_KEY)" in BRIDGE
    assert "ACTION_INLINE_REPLY" in BRIDGE
    assert "handleInlineReply" in BRIDGE
    assert "PendingIntent.FLAG_MUTABLE" in BRIDGE
    assert 'put("type", "ping")' in BRIDGE
    assert "current.cancel()" in BRIDGE
    assert "Notification.BubbleMetadata.Builder" not in BRIDGE
    assert "setBubbleMetadata" not in BRIDGE
    assert "cleanupLegacyConversationShortcuts" in BRIDGE


def test_inline_reply_goes_over_the_session_socket_and_receives_the_answer() -> None:
    assert '"send_agent_message_request"' in BRIDGE
    assert '"send_agent_message_response"' in BRIDGE
    assert '"agent_stream"' in BRIDGE
    assert '"turn_completed"' in BRIDGE
    assert '"turn_failed"' in BRIDGE


def test_personal_assistant_proactive_reply_becomes_an_android_notification() -> None:
    assert 'PROACTIVE_AGENT_ID = "personal-assistant"' in BRIDGE
    assert 'PROACTIVE_MAIN_SESSION = "main"' in BRIDGE
    assert "isProactiveNotificationSession(session)" in BRIDGE
    assert '"hello.ok"' in BRIDGE
    assert '"turn_completed"' in BRIDGE
    assert "catchUpPersonalAssistant" in BRIDGE
    assert '/api/agent/" + android.net.Uri.encode(PROACTIVE_AGENT_ID)' in BRIDGE
    assert "/history?session_id=" in BRIDGE
    assert 'NOTIFICATION_PREFS = "astmora_agent_notifications"' in BRIDGE
    assert 'NOTIFICATION_CURSOR = "personal_assistant_main_cursor"' in BRIDGE
    assert '"私人助理主动关心"' in BRIDGE
    assert 'boolean replay = payload.optBoolean("replay", false);' in BRIDGE
    assert "!replay" in BRIDGE
    assert "TimeUnit.SECONDS" in BRIDGE
    assert "requestNotificationPermission(context)" in WORKBENCH_API
    assert "android.Manifest.permission.POST_NOTIFICATIONS" in WORKBENCH_API


def test_phone_bridge_keeps_reconnecting_while_the_app_is_backgrounded() -> None:
    assert "ScheduledExecutorService watchdog" in BRIDGE
    assert "scheduleWithFixedDelay(" in BRIDGE
    assert "WIFI_MODE_FULL_HIGH_PERF" in BRIDGE
    assert '"astmora:device-bridge-network"' in BRIDGE
    assert "reconnectPending" in BRIDGE
    assert "SystemClock.elapsedRealtime() - lastPongAt > 45_000L" in BRIDGE
    assert "private volatile WebSocket connectingSocket" in BRIDGE
    assert "webSocket.send(hello.toString())" in BRIDGE
    assert "connectingSince < 20_000L" in BRIDGE
    assert "Settings.Secure.ANDROID_ID" in WORKBENCH_API
    assert '"android-native-" + androidId.ifEmpty' in WORKBENCH_API


def test_notification_click_opens_the_matching_agent_chat() -> None:
    assert "intent.workbenchNotificationRoute()" in HOST
    assert "override fun onNewIntent(intent: Intent)" in HOST
    assert "notificationRoute = notificationRoute" in HOST
    assert "onNotificationRouteHandled = { notificationRoute = null }" in HOST
    assert "reply_agent" in NOTIFICATION_ROUTE
    assert "reply_session" in NOTIFICATION_ROUTE
    assert "openAgent(route.agentId, session)" in WORKBENCH_ROOT
    assert "initialSession = uiState.selectedSessionId" in WORKBENCH_ROOT
    assert "initialSession.ifBlank { mainSession(agent) }" in WORKBENCH_ROOT
    assert '("open:" + agent + ":" + session).hashCode()' in BRIDGE


def test_device_notification_preserves_the_servers_reply_target() -> None:
    assert 'intent.putExtra("reply_agent", item.replyAgent)' in OVERLAY
    assert '!TextUtils.isEmpty(item.replySession) ? item.replySession : "main"' in OVERLAY
    assert 'EXTRA_REPLY_AGENT = "reply_agent"' in BRIDGE
    assert 'EXTRA_REPLY_SESSION = "reply_session"' in BRIDGE
