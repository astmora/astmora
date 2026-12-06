from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
API = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchApi.kt").read_text()
SETTINGS = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchSettings.kt").read_text()
CONFIG_UI = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchConfigCenter.kt").read_text()
UI = (ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchRoot.kt").read_text()


def test_android_config_center_wires_unified_config_and_llm_providers():
    assert "ConfigCenter," in SETTINGS
    assert "系统配置中心" in SETTINGS
    assert "ConfigCenterPanel(" in SETTINGS
    assert '"/api/config"' in API
    assert '"/api/config/batch"' in API
    assert '"/api/llm/providers"' in API
    assert '"/api/llm/providers/scan"' in API
    assert '"/api/security/policy"' in API
    assert "fun ConfigCenterPanel(" in CONFIG_UI
    assert "导入 .env" in CONFIG_UI
    assert "扫描模型" in CONFIG_UI
    assert "设置 → 系统配置中心" in UI
    for forbidden in ("paseo", "claude", "ghostty"):
        assert forbidden not in CONFIG_UI.lower()
        assert forbidden not in SETTINGS.lower()
