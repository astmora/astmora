from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
ANDROID_ROOT = ROOT / "clients/app/android/app/src/main/kotlin/ai/astmora/workbench/WorkbenchRoot.kt"
WEB_MESSAGES = ROOT / "clients/app/src/screens/messages.tsx"


def _slice(text: str, start_marker: str, end_marker: str) -> str:
    start = text.index(start_marker)
    end = text.index(end_marker, start)
    return text[start:end]


def test_android_composer_exposes_effort_and_permission_controls():
    text = ANDROID_ROOT.read_text(encoding="utf-8")
    composer = _slice(text, "private fun ChatComposer(", "private fun AttachmentChip(")
    assert 'label = "思考程度"' in composer
    assert 'label = "权限模式"' in composer
    assert "ic_lucide_brain" in composer
    assert "ic_lucide_shield_check" in composer
    assert "onSecurityMode" in composer
    assert "onAcpMode" in composer
    assert 'MenuOption("read_only", "只读")' in composer
    assert 'MenuOption("workspace_write", "工作区写入")' in composer
    assert 'MenuOption("danger_full_access", "完全权限")' in composer


def test_android_engine_dialog_focuses_on_engine_and_models_only():
    text = ANDROID_ROOT.read_text(encoding="utf-8")
    dialog = _slice(text, "private fun EngineModelDialog(", "private fun ModelSearchField(")
    assert 'text = "思考程度"' not in dialog
    assert 'text = "权限模式"' not in dialog


def test_web_composer_exposes_effort_and_permission_controls():
    text = WEB_MESSAGES.read_text(encoding="utf-8")
    toolbar = _slice(text, 'aria-label="选择模型与引擎"', "<Dialog\n        open={choiceOpen}")
    assert 'label="思考程度"' in toolbar
    assert 'label="权限模式"' in toolbar
    assert "onSecurityMode" in toolbar
    assert "onAcpMode" in toolbar


def test_web_engine_dialog_focuses_on_engine_and_models_only():
    text = WEB_MESSAGES.read_text(encoding="utf-8")
    dialog = _slice(text, "<DialogTitle>模型与引擎</DialogTitle>", "</DialogContent>")
    assert "<span>思考程度</span>" not in dialog
    assert "<span>权限模式</span>" not in dialog
