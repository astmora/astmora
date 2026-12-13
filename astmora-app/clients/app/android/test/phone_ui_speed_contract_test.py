from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
WORKBENCH_JAVA = ROOT / "app/src/main/java/ai/astmora/workbench"
CONTROL_JAVA = ROOT / "app/src/main/java/ai/astmora/control"
LEGACY_ALIAS = (
    ROOT / "app/src/main/java/com/google/android/accessibility/selecttospeak/SelectToSpeakService.java"
)
SERVER_CONTROL_TOOL = ROOT.parents[2] / "server/src/devices/control_tool.rs"
SERVER_HTTP_MOD = ROOT.parents[2] / "server/src/http/mod.rs"
PLUGINS_REPO = ROOT.parents[3] / "astmora-plugins/plugins"
PHONE_SKILL = PLUGINS_REPO / "phone-autopilot/SKILL.md"
QUICK_SKILL = PLUGINS_REPO / "device-quick/SKILL.md"


def test_legacy_device_executor_removed_and_native_control_preserved() -> None:
    assert not (WORKBENCH_JAVA / "AstmoraDeviceExecutor.java").exists()
    assert not (WORKBENCH_JAVA / "HeadlessRunner.java").exists()
    assert not (WORKBENCH_JAVA / "OverlayAutopilotHud.java").exists()
    assert not LEGACY_ALIAS.exists()

    assert (WORKBENCH_JAVA / "AstmoraOverlayService.java").exists()
    assert (WORKBENCH_JAVA / "OverlayQuickAskController.java").exists()
    assert (WORKBENCH_JAVA / "OverlayTranslationController.java").exists()
    assert (WORKBENCH_JAVA / "AstmoraAccessibilityService.java").exists()
    assert (CONTROL_JAVA / "AndroidControlExecutor.java").exists()
    assert (CONTROL_JAVA / "AstmoraShellHostMain.java").exists()


def test_server_and_life_device_skills_use_native_device_control_without_moralink() -> None:
    control_tool_rs = SERVER_CONTROL_TOOL.read_text(encoding="utf-8")
    http_mod_rs = SERVER_HTTP_MOD.read_text(encoding="utf-8")
    phone_md = PHONE_SKILL.read_text(encoding="utf-8")
    quick_md = QUICK_SKILL.read_text(encoding="utf-8")

    assert "/api/moralink/" not in http_mod_rs
    assert "/api/control/devices" in http_mod_rs
    assert "impl ToolProvider for DeviceControlToolProvider" in control_tool_rs
    assert "device_control" in phone_md
    assert "virtual" in phone_md
    assert "moralink" not in phone_md.lower()
    assert "device_control" in quick_md
    assert "moralink" not in quick_md.lower()
