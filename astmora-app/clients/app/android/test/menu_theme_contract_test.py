from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
THEME = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchTheme.kt").read_text()
UI = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchRoot.kt").read_text()
OVERLAY = (ROOT / "app/src/main/java/ai/astmora/workbench/AstmoraOverlayService.java").read_text()
CAPS = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchCapabilitiesAndNotices.kt").read_text()


def test_compose_menus_use_theme_popover():
    before_helper = UI.split("@Composable\nprivate fun ThemedMenu(")[0]
    assert "DropdownMenu(" not in before_helper
    assert "DropdownMenuItem(" not in before_helper
    assert "containerColor = colors.popover" in UI
    assert "colors.menuHover" in UI
    assert "colors.brandBright" in UI
    assert UI.count("ThemedMenu(") >= 3
    assert "popover = Color(0xFFFFFFFF)" in THEME
    assert "popover = Color(0xFF1F2329)" in THEME
    assert "menuHover = Color(0xFFF1F3F5)" in THEME
    assert "menuHover = Color(0xFF2A2F37)" in THEME
    assert "MaterialTheme(colorScheme = scheme, content = content)" in THEME


def test_overlay_selector_popups_follow_saved_theme():
    assert 'getString("theme_mode", "system")' in OVERLAY
    assert "actionPill.setBackground(OverlayTheme.card" in OVERLAY
    assert "capsule.setBackground(OverlayTheme.card" in OVERLAY
    assert "Color.argb(245, 17, 24, 39)" not in OVERLAY.split("OverlayTheme")[0]


def test_chat_sessions_open_from_the_composer():
    assert "switcherOpen" not in UI
    assert "keptThinking" not in UI
    assert "ReasoningBlock(stillThinking = false, text = thinking)" not in UI
    assert 'contentDescription = "打开会话列表"' in UI
    assert 'label = "窗口' not in UI
    assert "fun SessionSheet(" in UI
    assert "windowsOpen" in UI
    assert 'text = "窗口"' in UI
    assert "people: List<AgentSummary>" not in UI
    assert 'text = "其他人"' not in UI
    assert 'text = "新会话"' in UI
    assert 'text = "确认关闭"' in UI
    assert "maxHeight * 0.6f" in UI
    assert "height(44.dp)" in UI
    assert ".height(processSheetHeight)" not in UI.split("fun SessionSheet(")[0].split("visible = windowsOpen")[-1]
    assert "line.side != MessageSide.Note || line.text.isNotBlank()" in UI
    assert "executionPanelSteps(transcript.map { it.steps }, completedSteps)" in UI


def test_mobile_workbench_design_system_aligns_with_web():
    contacts = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchContacts.kt").read_text()
    process = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchProcess.kt").read_text()
    settings = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchSettings.kt").read_text()
    markdown = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchMarkdown.kt").read_text()
    haptics = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchHaptics.kt").read_text()
    cache_db = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchCacheDb.kt").read_text()
    workspace = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchWorkspace.kt").read_text()
    assert "Zinc(" in THEME
    assert "Midnight(" in THEME
    assert "Terracotta(" in THEME
    assert "Slate(" in THEME
    assert "PureBlack(" in THEME
    for forbidden in ("paseo", "claude", "ghostty"):
        assert forbidden not in THEME.lower()
        assert forbidden not in settings.lower()
        assert forbidden not in workspace.lower()
    assert "val userBubble: Color" in THEME
    assert "val userBubbleBorder: Color" in THEME
    assert "val codeBg: Color" in THEME
    assert "RoundedCornerShape(percent = 25)" in UI
    assert "RoundedCornerShape(12.dp)" in UI
    assert "colors.userBubbleBorder" in UI
    assert "fun ContactProfileView(" in contacts
    assert "fun ExecutionProcessPanel(" in process
    assert "fun collectProcessRuns(" in process
    assert "sealed interface ReceiptPiece" in process
    assert "fun InlineLiveTurnCapsule(" in process
    assert "fun CompletedTurnStepsPill(" in process
    assert "fun highlightCodeSyntax(" in markdown
    assert "fun ImageLightboxDialog(" in markdown
    assert "LinkAnnotation.Url" in markdown
    assert "fun WorkbenchSwitch(" in haptics
    assert "fun ShimmerSkeletonRows(" in haptics
    assert "fun Modifier.bouncyClickable(" in haptics
    assert "fun PulsingStatusDot(" in haptics
    assert "fun AnimatedFilterChip(" in haptics
    assert "ProfileHeroCard" in contacts
    assert "highlightCodeSyntax(" in contacts
    assert "SQLiteOpenHelper" in cache_db
    assert "enum class SettingsSubPage" in settings
    assert "slideInHorizontally" in UI
    assert "ThoughtBulb" not in UI
    assert "PredictiveBackHandler" in UI
    assert "PullToRefreshBox" in UI
    assert "SelectionContainer" in UI
    assert "ShareTargetDialog" in UI
    assert "WorkbenchDraftStore" in cache_db
    assert "searchMessagesForKeyword" in cache_db
    assert "fun FilesScreen(" in workspace
    assert "fun IssuesScreen(" in workspace
    assert "fun ServiceNoticesPinnedRow(" in CAPS
    assert "fun CapabilityCenterScreen(" in CAPS
    assert "fun KernelTelemetryCard(" in CAPS
    strings = (ROOT / "app/src/main/res/values/strings.xml").read_text()
    assert '<string name="app_name">Astmora</string>' in strings
    assert '<string name="title_activity_main">Astmora</string>' in strings
    gradle = (ROOT / "app/build.gradle.kts").read_text()
    assert 'applicationId = "ai.astmora"' in gradle
    launcher_xml = (ROOT / "app/src/main/res/mipmap-anydpi-v26/ic_launcher.xml").read_text()
    assert "@drawable/ic_launcher_foreground" in launcher_xml
    assert "@drawable/ic_launcher_monochrome" in launcher_xml
    assert "R.drawable.ic_stat_astmora" in (ROOT / "app/src/main/java/ai/astmora/workbench/AstmoraBridgeService.java").read_text()
