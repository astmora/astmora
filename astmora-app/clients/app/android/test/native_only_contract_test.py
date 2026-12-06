from hashlib import sha256
import json
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
APP_ROOT = ROOT / "app/src/main"
FORBIDDEN_TOKENS = (
    "webview",
    "android.webkit",
    "loaddatawithbaseurl",
    "capacitor",
    "getcapacitor",
    "addjavascriptinterface",
    "clients/app/dist",
)
SOURCE_FILES = [
    *APP_ROOT.rglob("*.java"),
    *APP_ROOT.rglob("*.kt"),
    *APP_ROOT.rglob("*.xml"),
    ROOT / "app/build.gradle.kts",
    ROOT / "build.gradle.kts",
    ROOT / "settings.gradle.kts",
    ROOT / "gradle/libs.versions.toml",
]


def test_new_android_app_has_no_embedded_web_shell() -> None:
    for path in SOURCE_FILES:
        source = path.read_text(encoding="utf-8")
        normalized = source.lower()
        for token in FORBIDDEN_TOKENS:
            assert token not in normalized, f"{path.relative_to(ROOT)} contains {token}"
        assert ".loadUrl(" not in source, f"{path.relative_to(ROOT)} loads a WebView URL"


def test_launcher_directly_enters_the_compose_workbench() -> None:
    activity = (APP_ROOT / "java/ai/astmora/workbench/MainActivity.java").read_text(
        encoding="utf-8"
    )
    host = (APP_ROOT / "kotlin/ai/astmora/workbench/ComposeHostActivity.kt").read_text(
        encoding="utf-8"
    )
    root = (APP_ROOT / "kotlin/ai/astmora/workbench/WorkbenchRoot.kt").read_text(
        encoding="utf-8"
    )
    manifest = (APP_ROOT / "AndroidManifest.xml").read_text(encoding="utf-8")

    assert "public class MainActivity extends ComposeHostActivity" in activity
    assert "open class ComposeHostActivity" in host
    assert "WorkbenchApi.startBridge(this)" in host
    assert "WorkbenchRoot(" in host
    assert "InterfaceModeStore" not in root
    assert 'android:name=".MainActivity"' in manifest
    assert 'android:name=".ComposeHostActivity"' not in manifest


def test_embedded_android_assets_are_empty() -> None:
    assets = ROOT / "app/src/main/assets"
    assert not assets.exists() or list(assets.iterdir()) == []


def test_built_update_manifest_matches_the_apk() -> None:
    apk = ROOT / "app/build/outputs/apk/debug/app-debug.apk"
    manifest_path = Path(str(apk) + ".json")
    assert apk.is_file()
    assert manifest_path.is_file()

    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    digest = sha256()
    with apk.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)

    assert manifest["sha256"] == digest.hexdigest()
    assert manifest["size"] == apk.stat().st_size
    assert manifest["version_code"] > 2026110803
    assert manifest["url"] == "/install/astmora.apk"
