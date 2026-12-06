from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
SERVICE = (
    ROOT
    / "app/src/main/java/ai/astmora/workbench/AstmoraAccessibilityService.java"
).read_text(encoding="utf-8")
HOST = (
    ROOT
    / "app/src/main/kotlin/ai/astmora/workbench/ComposeHostActivity.kt"
).read_text(encoding="utf-8")


def test_root_phone_merges_astmora_into_existing_accessibility_services() -> None:
    assert "public static boolean enableWithRoot" in SERVICE
    assert "ENABLED_ACCESSIBILITY_SERVICES" in SERVICE
    assert "ACCESSIBILITY_ENABLED" in SERVICE
    assert "preferSelfService(" in SERVICE
    assert "removeSelfServices(" in SERVICE
    assert "ensureAccessibilityWithRoot()" in HOST
    assert "if (AstmoraAccessibilityService.connected()) return" in HOST
