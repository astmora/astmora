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
# Only the isolated in-app mini-program plugin runner is allowed to host third-party
# Workbench Plugin HTML/ESM UIs via the system WebView engine; the entire main
# Astmora shell (Messages, Contacts, Apps Hub, Workspace, Settings) stays 100% pure Compose.
PLUGIN_RUNNER_ALLOWLIST = {
    "app/src/main/kotlin/ai/astmora/workbench/WorkbenchAppRunner.kt",
}
PLUGIN_RUNNER_PERMITTED_TOKENS = {"webview", "android.webkit"}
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
        rel = path.relative_to(ROOT).as_posix()
        is_plugin_runner = rel in PLUGIN_RUNNER_ALLOWLIST
        source = path.read_text(encoding="utf-8")
        normalized = source.lower()
        for token in FORBIDDEN_TOKENS:
            if is_plugin_runner and token in PLUGIN_RUNNER_PERMITTED_TOKENS:
                continue
            assert token not in normalized, f"{rel} contains {token}"
        if not is_plugin_runner:
            assert ".loadUrl(" not in source, f"{rel} loads a WebView URL"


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
