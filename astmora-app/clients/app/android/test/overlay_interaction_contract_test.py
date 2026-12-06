from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
OVERLAY = (
    ROOT
    / "app/src/main/java/ai/astmora/workbench/AstmoraOverlayService.java"
).read_text(encoding="utf-8")
SELECTION_SHEET = (
    ROOT
    / "app/src/main/java/ai/astmora/workbench/OverlaySelectionSheet.java"
).read_text(encoding="utf-8")


def test_word_burst_and_region_selection_sheet_contract() -> None:
    assert "showWordBurst(" in OVERLAY
    assert "OverlaySelectionSheet" in OVERLAY
    assert "OverlaySelectionSheet.tokenizeWords" in OVERLAY
    assert "tokenizeWords(" in SELECTION_SHEET
    assert "fillContiguousRange(" in SELECTION_SHEET
    assert "joinSelectedWords(" in SELECTION_SHEET


def test_region_ocr_opens_word_burst_without_overwriting_clipboard() -> None:
    ocr = OVERLAY.split("private void runRegionOcr(", 1)[1].split("private void dockBallAfterDrag(", 1)[0]
    assert "setPrimaryClip" not in ocr
    assert "showWordBurst(text, tipX, tipY);" in ocr


def test_agent_phone_actions_turn_the_ball_into_a_cursor() -> None:
    assert "public void showAgentCursor(int x, int y, boolean press)" in OVERLAY
    assert "ball.setVisibility(View.INVISIBLE)" in OVERLAY
    assert "pulseAgentClick" in OVERLAY
    assert "AGENT_CURSOR_HOLD_MS = 2400L" in OVERLAY
    assert "AGENT_CURSOR_CLICK_HOLD_MS = 3000L" in OVERLAY
    assert "glideAgentPointer(" in OVERLAY
    assert "agentClickHalo" in OVERLAY
    assert "finishAgentCursorRestore" in OVERLAY


def test_floating_orb_uses_concentric_glass_and_edge_snap_preview() -> None:
    assert "class FloatingOrbView" in OVERLAY
    assert "RadialGradient" in OVERLAY
    assert "setEdgeSnapPreview" in OVERLAY
    assert 'ball.setText("✦")' not in OVERLAY


def test_vertical_ball_swipe_is_reachable_and_home_has_intent_fallback() -> None:
    assert "Math.hypot(dx, dy) > dp(12)" in OVERLAY
    assert "Intent.CATEGORY_HOME" in OVERLAY
    assert "performBallHomeGesture()" in OVERLAY


def test_floating_ball_avoids_soft_keyboard_and_restores_position() -> None:
    service = (
        ROOT / "app/src/main/java/ai/astmora/workbench/AstmoraAccessibilityService.java"
    ).read_text(encoding="utf-8")
    assert "SOFT_INPUT_ADJUST_RESIZE" in OVERLAY
    assert "FLAG_ALT_FOCUSABLE_IM" in OVERLAY
    assert "effectiveBallScreenY()" in OVERLAY
    assert "notifyAccessibilityImeTop" in OVERLAY
    assert "TYPE_INPUT_METHOD" in service


def test_fluid_notification_capsule_excludes_system_notification_takeover() -> None:
    manifest = (ROOT / "app/src/main/AndroidManifest.xml").read_text(encoding="utf-8")
    bridge = (
        ROOT / "app/src/main/java/ai/astmora/workbench/AstmoraBridgeService.java"
    ).read_text(encoding="utf-8")
    listener = (
        ROOT / "app/src/main/java/ai/astmora/workbench/AstmoraNotificationListenerService.java"
    ).read_text(encoding="utf-8")
    settings = (
        ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchSettings.kt"
    ).read_text(encoding="utf-8")

    assert "AstmoraNotificationListenerService" in manifest
    assert "BIND_NOTIFICATION_LISTENER_SERVICE" in manifest
    assert "extends NotificationListenerService" in listener
    assert "showExternalNotification(" not in listener
    assert "if (item == null || !item.internal) return;" in OVERLAY
    assert "AstmoraOverlayService.showAgentNotification(" in bridge
    assert "class CapsuleHostLayout" in OVERLAY
    assert "class OverlayNotification" in OVERLAY
    assert "unreadDotAnimator" in OVERLAY
    assert "retractCapsuleToAnchor" in OVERLAY
    assert "MainActivity.class" in OVERLAY
    assert "ACTION_NOTIFICATION_LISTENER_SETTINGS" in settings
    assert "灵动通知胶囊" in settings
    assert "接管其他应用通知" not in settings


def test_quick_ask_inline_reply_and_ai_suggestions() -> None:
    quick = (
        ROOT / "app/src/main/java/ai/astmora/workbench/OverlayQuickAskController.java"
    ).read_text(encoding="utf-8")
    agent_client = (
        ROOT / "app/src/main/java/ai/astmora/workbench/OverlayAgentClient.java"
    ).read_text(encoding="utf-8")

    assert "openQuickAsk(" in quick
    assert "openInlineNotificationReply(" in quick
    assert "sendExternalRemoteReply(" in quick
    assert "SpeechRecognizer" in quick
    assert "FLAG_NOT_FOCUSABLE" in quick
    assert "canDirectReply()" in OVERLAY
    assert "✦ 帮回" in OVERLAY
    assert "suggestNotificationReplies(" in agent_client
    assert "/api/agent/" in agent_client
    assert "/api/files/upload" in agent_client
    assert "attachment_paths" in agent_client


def test_edge_dock_stash_and_cross_device_desktop_relay() -> None:
    stash = (
        ROOT / "app/src/main/java/ai/astmora/workbench/OverlayStashStore.java"
    ).read_text(encoding="utf-8")

    assert "SOURCE_DESKTOP" in stash
    assert "addImage(" in stash
    assert "onDesktopClipboardReceived(" in OVERLAY
    assert "togglePinnedPackage(" in OVERLAY


def test_autopilot_hud_sensitive_approval_context_assistant_and_settings() -> None:
    ctx = (
        ROOT / "app/src/main/java/ai/astmora/workbench/OverlayContextAssistant.java"
    ).read_text(encoding="utf-8")
    prefs = (
        ROOT / "app/src/main/java/ai/astmora/workbench/OverlayPreferences.java"
    ).read_text(encoding="utf-8")
    settings = (
        ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchSettings.kt"
    ).read_text(encoding="utf-8")

    assert "OnPrimaryClipChangedListener" in ctx
    assert "isFullscreenLandscapeGuardActive(" in ctx
    assert "ACTION_QUICK_ASK" in prefs
    assert "ACTION_NOTIFICATIONS" in prefs
    assert "FloatingCopilotControlCard" in settings
    assert "高风险动作悬浮审批" in settings
    assert "剪贴板意图微提示" in settings
