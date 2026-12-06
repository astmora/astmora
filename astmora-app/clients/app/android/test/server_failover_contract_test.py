from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
CONFIG = (
    ROOT / "app/src/main/kotlin/ai/astmora/workbench/ServerEndpointConfig.kt"
).read_text(encoding="utf-8")
API = (
    ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchApi.kt"
).read_text(encoding="utf-8")
BRIDGE = (
    ROOT / "app/src/main/java/ai/astmora/workbench/AstmoraBridgeService.java"
).read_text(encoding="utf-8")
UI = (
    ROOT / "app/src/main/kotlin/ai/astmora/workbench/WorkbenchSettings.kt"
).read_text(encoding="utf-8")


def test_server_endpoint_config_supports_lan_public_and_failover() -> None:
    assert "enum class ServerNetworkKind" in CONFIG
    assert 'Lan("lan", "局域网")' in CONFIG
    assert 'Public("public", "公网")' in CONFIG
    assert "fun normalizeServerBaseUrl(" in CONFIG
    assert "fun resolveCandidateEndpoints(" in CONFIG
    assert "object ServerEndpointStore" in CONFIG
    assert "fun candidateWebSocketUrls(" in CONFIG


def test_workbench_api_uses_endpoint_failover_and_probing() -> None:
    assert "ServerEndpointStore.candidateEndpoints(" in API
    assert "executeWithFailover(" in API
    assert "suspend fun probeEndpoint(" in API


def test_bridge_service_rotates_websocket_endpoints_with_failover() -> None:
    assert "ServerEndpointStore.candidateWebSocketUrls(" in BRIDGE
    assert "ServerEndpointStore.markWebSocketSuccess(" in BRIDGE
    assert "ServerEndpointStore.markWebSocketFailed(" in BRIDGE


def test_settings_ui_exposes_server_endpoint_management_and_probing() -> None:
    assert "fun ServerEndpointsCard(" in UI
    assert "fun ServerEndpointDialog(" in UI
    assert '"服务器连接"' in UI
    assert '"服务端地址"' in UI
    assert '"测试连接"' in UI
    assert "自动故障转移" in UI
