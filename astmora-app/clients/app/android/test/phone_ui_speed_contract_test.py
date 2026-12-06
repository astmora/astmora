from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
WORKBENCH_JAVA = ROOT / "app/src/main/java/ai/astmora/workbench"
LEGACY_ALIAS = (
    ROOT / "app/src/main/java/com/google/android/accessibility/selecttospeak/SelectToSpeakService.java"
)
SERVER_DEVICES = ROOT.parents[2] / "server/src/devices/mod.rs"
SERVER_HTTP_MOD = ROOT.parents[2] / "server/src/http/mod.rs"
PLUGINS_REPO = ROOT.parents[3] / "astmora-plugins/plugins"
PHONE_SKILL = PLUGINS_REPO / "phone-autopilot/SKILL.md"
QUICK_SKILL = PLUGINS_REPO / "device-quick/SKILL.md"


def test_remote_device_control_removed_and_overlay_preserved() -> None:
    assert not (WORKBENCH_JAVA / "AstmoraDeviceExecutor.java").exists()
    assert not (WORKBENCH_JAVA / "HeadlessRunner.java").exists()
    assert not (WORKBENCH_JAVA / "OverlayAutopilotHud.java").exists()
    assert not LEGACY_ALIAS.exists()

    assert (WORKBENCH_JAVA / "AstmoraOverlayService.java").exists()
    assert (WORKBENCH_JAVA / "OverlayQuickAskController.java").exists()
    assert (WORKBENCH_JAVA / "OverlayTranslationController.java").exists()
    assert (WORKBENCH_JAVA / "AstmoraAccessibilityService.java").exists()


def test_server_and_life_device_skills_delegate_to_moralink_cli() -> None:
    devices_rs = SERVER_DEVICES.read_text(encoding="utf-8")
    http_mod_rs = SERVER_HTTP_MOD.read_text(encoding="utf-8")
    phone_md = PHONE_SKILL.read_text(encoding="utf-8")
    quick_md = QUICK_SKILL.read_text(encoding="utf-8")

    assert "/api/devices/{id}/command" not in http_mod_rs
    assert "ToolProvider" not in devices_rs
    assert "moralink phone" in phone_md
    assert "virtual open" in phone_md
    assert "--pip" in phone_md
    assert "stream-url" in phone_md
    assert "moralink phone" in quick_md
