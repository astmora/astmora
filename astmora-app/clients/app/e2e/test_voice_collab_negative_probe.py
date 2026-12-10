"""负向变异探针（工单 #104 验收标准 1：红→绿证明用例真实有效，防 #100 假阴性复发）。

不依赖 astmora 二进制：用最小 stub HTTP 服务模拟 17bdd02 的 lease 端点契约——
- 绿色 stub（与真实服务行为一致）→ case_browser_lease_lifecycle 必须通过；
- 变异 A（路由消失，等价特性面被移除/回退）→ 用例必须红；
- 变异 B（响应形状退化：ok:true 但缺 lease 字段）→ 用例必须红；
- 变异 C（TTL 钳制丢失：5s 原样生效）→ 用例必须红（过期契约破坏）。

红→绿双向闭环 = e2e 用例对「特性面回归」具备真实检出能力，不是永远绿的空转。
"""

from __future__ import annotations

import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

try:
    from . import cases_voice_collab as cvc
    from .cases_api import ApiClient
except ImportError:
    import cases_voice_collab as cvc
    from cases_api import ApiClient


def _make_stub_server(mutations: set[str]) -> tuple[ThreadingHTTPServer, dict]:
    state: dict = {"leases": {}}

    class Handler(BaseHTTPRequestHandler):
        server_version = "e2eLeaseStub/1.0"

        def log_message(self, *args) -> None:  # noqa: ARG002,ANN002
            pass

        def _send(self, code: int, payload: dict) -> None:
            body = json.dumps(payload).encode()
            self.send_response(code)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self) -> None:
            if self.path.startswith("/api/browser/leases") and "drop_route" not in mutations:
                self._send(200, {"ok": True, "leases": list(state["leases"].values())})
            else:
                self._send(404, {"error": "not found"})

        def do_POST(self) -> None:
            length = int(self.headers.get("content-length") or 0)
            body = json.loads(self.rfile.read(length) or b"{}")
            if self.path == "/api/browser/leases" and "drop_route" not in mutations:
                if not str(body.get("grantee_agent_id", "")).strip():
                    self._send(400, {"error": "grantee_agent_id cannot be empty"})
                    return
                mode = str(body.get("mode") or "read_only")
                if mode not in ("read_only", "interactive"):
                    self._send(400, {"error": f"invalid lease mode: {mode}"})
                    return
                now_ms = int(time.time() * 1000)
                if "no_ttl_clamp" in mutations:
                    ttl_secs = int(body.get("ttl_secs") or 600)
                else:
                    ttl_secs = max(60, min(3600, int(body.get("ttl_secs") or 600)))
                lease = {
                    "lease_id": f"lease-e2e-{len(state['leases'])}",
                    "grantee_agent_id": body["grantee_agent_id"],
                    "source_profile": str(body.get("source_profile") or ""),
                    "target_tab_id": body.get("target_tab_id"),
                    "mode": mode,
                    "require_high_risk_approval": bool(body.get("require_high_risk_approval", True)),
                    "created_at_ms": now_ms,
                    "expires_at_ms": now_ms + ttl_secs * 1000,
                    "tab_title": str(body.get("tab_title") or ""),
                    "tab_url": str(body.get("tab_url") or ""),
                }
                if "shape_regression" in mutations:
                    self._send(200, {"ok": True})  # 形状退化：缺 lease 字段
                    return
                state["leases"][lease["lease_id"]] = lease
                self._send(200, {"ok": True, "lease": lease})
            elif self.path.startswith("/api/browser/approvals/"):
                self._send(404, {"error": "approval not found"})
            else:
                self._send(404, {"error": "not found"})

        def do_DELETE(self) -> None:
            lid = self.path.rsplit("/", 1)[-1]
            removed = state["leases"].pop(lid, None)
            self._send(200, {"ok": True, "revoked": removed is not None, "lease": removed})

    srv = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, state


def _run_lease_case(base: str):
    api = ApiClient(base=base)
    return cvc.case_browser_lease_lifecycle(api, lambda: None, "probe-run")


def test_green_stub_lease_case_passes():
    srv, _ = _make_stub_server(set())
    try:
        result = _run_lease_case(f"http://127.0.0.1:{srv.server_address[1]}")
        assert result.ok, f"绿色 stub（契约一致）用例应通过，实际红：{result.error}"
    finally:
        srv.shutdown()


@pytest.mark.parametrize(
    "mutation",
    [
        pytest.param({"drop_route"}, id="A_lease_route_missing"),
        pytest.param({"shape_regression"}, id="B_response_shape_regression"),
        pytest.param({"no_ttl_clamp"}, id="C_ttl_clamp_lost"),
    ],
)
def test_mutated_stub_lease_case_must_fail(mutation):
    srv, _ = _make_stub_server(mutation)
    try:
        result = _run_lease_case(f"http://127.0.0.1:{srv.server_address[1]}")
        assert not result.ok, (
            f"变异 {mutation} 下用例仍绿——假阴性盲区（#100 复发风险）："
            f"用例未检出特性面回归"
        )
    finally:
        srv.shutdown()
