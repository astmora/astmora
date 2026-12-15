#!/usr/bin/env python3
"""End-to-end tests for Python Plugin SDK and scripts/astmora_plugin_tool.py."""

from __future__ import annotations

import io
import json
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.request
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(REPO_ROOT / "packages" / "astmora-plugin-sdk" / "server"))
sys.path.insert(0, str(REPO_ROOT / "scripts"))

import astmora_plugin_tool as tool
from python_sdk import McpTool, PluginRuntimeEnv, create_http_plugin_server, run_script_rpc


def _post_json(url: str, body: dict) -> dict:
    req = urllib.request.Request(
        url,
        data=json.dumps(body).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=3) as resp:
        return json.loads(resp.read().decode("utf-8"))


class TestPythonSdkAndTool(unittest.TestCase):
    def test_runtime_env_and_script_rpc(self) -> None:
        env = PluginRuntimeEnv.from_env(
            env={
                "ASTMORA_PLUGIN_ID": "py-demo",
                "ASTMORA_PLUGIN_PORT": "9000",
                "ASTMORA_PLUGIN_CFG_MODE": "fast",
                "ASTMORA_PLUGIN_PY_DEMO_TOKEN": "vault-tok",
            },
            argv=["--port", "9444", "--data-dir", "/tmp/py-demo-data"],
        )
        self.assertEqual(env.port, 9444)
        self.assertEqual(env.data_dir, "/tmp/py-demo-data")
        self.assertEqual(env.get_config("mode"), "fast")
        self.assertEqual(env.get_secret("token"), "vault-tok")

        out = io.StringIO()
        run_script_rpc(
            {"double": lambda p, ctx: {"v": int(p["n"]) * 2, "pid": ctx["plugin_id"]}},
            stdin=io.StringIO(json.dumps({"plugin_id": "py-demo", "method": "double", "params": {"n": 21}})),
            stdout=out,
        )
        self.assertEqual(json.loads(out.getvalue()), {"ok": True, "result": {"v": 42, "pid": "py-demo"}})

    def test_python_http_plugin_server_health_rpc_mcp(self) -> None:
        httpd = create_http_plugin_server(
            name="py-http-demo",
            version="1.2.3",
            port=0,
            rpc={"mul": lambda p, _ctx: {"product": int(p["a"]) * int(p["b"])}},
            mcp_tools=[
                McpTool(
                    name="py_http_demo_ping",
                    description="Ping tool",
                    input_schema={"type": "object", "properties": {}},
                    handler=lambda _a, _ctx: {"alive": True},
                )
            ],
        )
        port = httpd.server_address[1]
        t = threading.Thread(target=httpd.serve_forever, daemon=True)
        t.start()
        try:
            base = f"http://127.0.0.1:{port}"
            with urllib.request.urlopen(f"{base}/health", timeout=2) as r:
                health = json.loads(r.read())
            self.assertEqual(health["status"], "ok")
            self.assertEqual(health["version"], "1.2.3")

            rpc_res = _post_json(f"{base}/rpc", {"method": "mul", "params": {"a": 6, "b": 7}})
            self.assertEqual(rpc_res, {"ok": True, "result": {"product": 42}})

            listed = _post_json(f"{base}/mcp", {"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
            self.assertEqual([x["name"] for x in listed["result"]["tools"]], ["py_http_demo_ping"])

            called = _post_json(
                f"{base}/mcp",
                {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "py_http_demo_ping", "arguments": {}}},
            )
            self.assertEqual(json.loads(called["result"]["content"][0]["text"]), {"alive": True})
        finally:
            httpd.shutdown()
            httpd.server_close()
            t.join(timeout=2)

    def test_scaffold_all_tiers_validate_strict_and_run_live(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            cases = [
                ("demo-l0", "l0", "node"),
                ("demo-l1-py", "l1", "python"),
                ("demo-l1-js", "l1", "node"),
                ("demo-l2-js", "l2", "node"),
                ("demo-l2-py", "l2", "python"),
            ]
            for pid, tier, lang in cases:
                pdir = root / pid
                tool.scaffold_plugin(
                    pdir,
                    plugin_id=pid,
                    name=f"测试 {pid}",
                    tier=tier,
                    lang=lang,
                    category="engineering",
                    icon="sparkles",
                    force=False,
                )
                passed, report = tool.validate_plugin(pdir, strict=True)
                self.assertTrue(passed, f"{pid} strict validation failed: {report['findings']}")
                self.assertTrue(report["tree_sha256"].startswith("sha256:"))
                self.assertIn("ui/entry.mjs", report["ui_module_sha256"])

            # Live-execute scaffolded L1 Python script
            l1_py_out = subprocess.check_output(
                [sys.executable, str(root / "demo-l1-py/scripts/rpc.py")],
                input=json.dumps({"plugin_id": "demo-l1-py", "method": "ping", "params": {"x": 1}, "data_dir": td}),
                text=True,
                timeout=5,
            )
            self.assertTrue(json.loads(l1_py_out)["result"]["pong"])

            # Live-execute scaffolded L2 Node server
            import socket
            s = socket.socket()
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
            s.close()
            proc = subprocess.Popen(
                ["node", str(root / "demo-l2-js/scripts/server.mjs"), "--port", str(port), "--data-dir", td],
            )
            try:
                base = f"http://127.0.0.1:{port}"
                for _ in range(30):
                    try:
                        with urllib.request.urlopen(f"{base}/health", timeout=1) as r:
                            if json.loads(r.read()).get("status") == "ok":
                                break
                    except Exception:
                        time.sleep(0.1)
                else:
                    self.fail("scaffolded L2 Node server did not become healthy")
                added = _post_json(f"{base}/rpc", {"method": "add_item", "params": {"title": "Ship SDK"}})
                self.assertTrue(added["ok"])
                self.assertEqual(added["result"]["count"], 1)
                tools_resp = _post_json(f"{base}/mcp", {"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
                tool_names = [t["name"] for t in tools_resp["result"]["tools"]]
                self.assertIn("demo_l2_js_list_items", tool_names)
            finally:
                proc.terminate()
                proc.wait(timeout=5)

    def test_validator_catches_spec_and_security_violations(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            pdir = Path(td) / "bad-plugin"
            tool.scaffold_plugin(
                pdir,
                plugin_id="bad-plugin",
                name="Bad",
                tier="l0",
                lang="node",
                category="engineering",
                icon="puzzle",
                force=False,
            )
            # Inject unscoped CSS, unbundled import, localStorage, hidden zero-width char, and secret
            (pdir / "ui/entry.css").write_text("body { color: red; }\n", encoding="utf-8")
            (pdir / "ui/entry.mjs").write_text(
                "import { x } from '@astmora/plugin-sdk';\n"
                "export function mount() {\n"
                "  localStorage.setItem('k', 'v');\n"
                "  const hidden = '\u200b';\n"
                "  const key = 'sk-1234567890abcdefghijklmno';\n"
                "  return () => {};\n"
                "}\n",
                encoding="utf-8",
            )
            passed, report = tool.validate_plugin(pdir, strict=True)
            self.assertFalse(passed)
            rules = {f["rule"] for f in report["findings"]}
            self.assertIn("unscoped_global_css", rules)
            self.assertIn("unbundled_esm_import", rules)
            self.assertIn("client_side_storage_usage", rules)
            self.assertIn("hidden_unicode_control", rules)
            self.assertIn("embedded_secret", rules)

    def test_official_hello_workbench_example_passes_strict(self) -> None:
        passed, report = tool.validate_plugin(REPO_ROOT / "examples/plugins/plugins/hello-workbench", strict=True)
        self.assertTrue(passed, f"hello-workbench strict validation failed: {report['findings']}")


if __name__ == "__main__":
    unittest.main()
