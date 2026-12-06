from pathlib import Path

ANDROID_ROOT = Path(__file__).resolve().parents[1] / "app" / "src" / "main" / "kotlin" / "ai" / "astmora" / "workbench"
WEB_ROOT = Path(__file__).resolve().parents[2] / "src"


def test_android_model_prefix_grouping_helper_exists():
    helper = (ANDROID_ROOT / "ModelPrefixGrouping.kt").read_text(encoding="utf-8")
    assert "internal fun extractModelPrefix(" in helper
    assert "internal fun <T> groupModelsByPrefix(" in helper
    assert "OTHER_PREFIX_KEY" in helper
    assert '"minimax" to "MiniMax"' in helper
    assert "indexOf('/')" in helper


def test_android_engine_dialog_uses_prefix_grouping_and_search():
    root = (ANDROID_ROOT / "WorkbenchRoot.kt").read_text(encoding="utf-8")
    assert "val allAcpPrefixGroups = remember(acpNamedRows)" in root
    assert "val allApiPrefixGroups = remember(scopedApiModels)" in root
    assert "ModelSearchField(" in root
    assert "PrefixFilterRow(" in root
    assert "PrefixGroupHeaderRow(" in root
    assert "private fun ModelSearchField(" in root
    assert "private fun <T> PrefixFilterRow(" in root
    assert "private fun PrefixGroupHeaderRow(" in root


def test_web_model_prefix_grouping_wired_in_chat_and_settings():
    helper = (WEB_ROOT / "lib" / "model-groups.ts").read_text(encoding="utf-8")
    assert "export function extractModelPrefix(" in helper
    assert "export function groupModelsByPrefix<" in helper

    messages = (WEB_ROOT / "screens" / "messages.tsx").read_text(encoding="utf-8")
    assert "groupModelsByPrefix" in messages
    assert "allApiPrefixGroups" in messages
    assert "allAcpPrefixGroups" in messages
    assert "toggleGroupExpanded" in messages

    settings_mgr = (WEB_ROOT / "components" / "llm-provider-manager.tsx").read_text(encoding="utf-8")
    assert "groupModelsByPrefix" in settings_mgr
    assert "expandedCatalogGroups" in settings_mgr
