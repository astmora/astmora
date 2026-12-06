from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "app/src/main/AndroidManifest.xml"
WORKBENCH_ROOT = ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchRoot.kt"
CHAT_SCROLL_POLICY = ROOT / "app/src/main/kotlin/ai/astmora/workbench/ChatScrollPolicy.kt"


def test_chat_panel_resizes_with_the_ime_instead_of_being_covered() -> None:
    manifest = MANIFEST.read_text(encoding="utf-8")
    root = WORKBENCH_ROOT.read_text(encoding="utf-8")

    assert 'android:windowSoftInputMode="adjustResize"' in manifest
    assert ".fillMaxSize()\n            .background(colors.background)\n            .imePadding()" in root


def test_opening_the_ime_repositions_a_followed_chat_to_latest() -> None:
    root = WORKBENCH_ROOT.read_text(encoding="utf-8")
    policy = CHAT_SCROLL_POLICY.read_text(encoding="utf-8")

    assert "val imeVisible = WindowInsets.isImeVisible" in root
    assert "imeVisible,\n    ) {" in root
    assert "imeVisible = imeVisible" in root
    assert "imeVisible: Boolean = false" in policy
    assert "streaming || imeVisible -> ChatScrollAction.FollowLatestImmediately" in policy
    assert "snapshotFlow { listState.layoutInfo.viewportSize.height }" in root
