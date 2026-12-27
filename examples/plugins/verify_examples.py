#!/usr/bin/env python3
"""Build `registry.json` and run end-to-end verification for all example plugins.

Usage:
  python3 examples/plugins/verify_examples.py --write-registry   # regenerate registry.json + run all checks
  python3 examples/plugins/verify_examples.py                    # verify registry.json + run all checks
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import py_compile
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

try:
    import yaml
except ImportError:
    print("error: PyYAML is required (pip install pyyaml)", file=sys.stderr)
    sys.exit(2)


ROOT = Path(__file__).resolve().parent
PLUGINS_DIR = ROOT / "plugins"
REGISTRY_PATH = ROOT / "registry.json"
IGNORED_NAMES = {".git", "__pycache__", ".DS_Store"}


def compute_tree_sha256(root: Path) -> str:
    """Bit-for-bit compatible with astmora-core/src/capability/trust.rs::compute_tree_sha256."""
    files: list[tuple[str, Path]] = []
    for p in root.rglob("*"):
        if any(part in IGNORED_NAMES for part in p.relative_to(root).parts):
            continue
        if p.is_symlink():
            raise ValueError(f"symlink forbidden in plugin: {p}")
        if p.is_file():
            files.append((p.relative_to(root).as_posix(), p))
    files.sort(key=lambda item: item[0].encode("utf-8"))
    outer = hashlib.sha256()
    for rel, path in files:
        file_hex = hashlib.sha256(path.read_bytes()).hexdigest()
        outer.update(f"{rel}\0{file_hex}\n".encode("utf-8"))
    return "sha256:" + outer.hexdigest()


def build_registry() -> dict:
    plugins_map: dict[str, dict] = {}
    for pdir in sorted(PLUGINS_DIR.iterdir()):
        if not pdir.is_dir():
            continue
        manifest_path = pdir / "PLUGIN.yaml"
        if not manifest_path.is_file():
            raise ValueError(f"missing PLUGIN.yaml in {pdir}")
        meta = yaml.safe_load(manifest_path.read_text(encoding="utf-8"))
        pid = str(meta.get("id") or pdir.name).strip()
        version = str(meta.get("version") or "1.0.0").strip()
        tree_sha = compute_tree_sha256(pdir)
        caps = meta.get("capabilities") or []
        raw_kind = str(meta.get("kind") or "").strip().lower()
        if raw_kind in ("app", "skill", "extension"):
            kind = raw_kind
        elif "ui" in caps or meta.get("nav_entry") or (isinstance(meta.get("runtime"), dict) and meta["runtime"].get("ui_path")):
            kind = "app"
        elif "guard" in caps or "channel" in caps:
            kind = "extension"
        else:
            kind = "skill"
        entry = {
            "name": meta.get("name") or pid,
            "latest": version,
            "kind": kind,
            "category": meta.get("category") or "engineering",
            "tags": meta.get("tags") or [],
            "description": meta.get("description") or "",
            "capabilities": caps,
            "required_tools": meta.get("required_tools") or [],
            "config_schema": meta.get("config_schema") or [],
            "has_adapter": bool(meta.get("runtime")),
            "versions": {
                version: {
                    "path": f"plugins/{pdir.name}",
                    "tree_sha256": tree_sha,
                    "trained_targets": [],
                }
            },
        }
        if meta.get("icon"):
            entry["icon"] = str(meta.get("icon")).strip()
        plugins_map[pid] = entry
    return {
        "schema_version": 2,
        "repo_name": "astmora-plugin-examples",
        "tap_name": "examples",
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "plugins": plugins_map,
        "blueprints": {},
    }


def check_syntax_all_python() -> None:
    for py_file in sorted(PLUGINS_DIR.rglob("*.py")):
        py_compile.compile(str(py_file), doraise=True)
    print("OK: all example Python scripts compile cleanly")


def verify_hello_workbench() -> None:
    pdir = PLUGINS_DIR / "hello-workbench"
    meta = yaml.safe_load((pdir / "PLUGIN.yaml").read_text(encoding="utf-8"))
    assert meta["id"] == "hello-workbench"
    assert meta["nav_entry"].get("ui_module") == "ui/entry.mjs"
    assert (pdir / "ui/entry.mjs").is_file()
    assert (pdir / "ui/entry.css").is_file()
    assert (pdir / "ui/panel.mjs").is_file()
    assert (pdir / "ui/panel.css").is_file()
    assert (pdir / "ui/index.html").is_file()
    assert (pdir / "ui/panel.html").is_file()
    assert meta["contributes"]["workbench_panels"][0].get("ui_module") == "ui/panel.mjs"
    assert not (pdir / "SKILL.md").exists(), "pure UI example should not have SKILL.md"
    for key in ("commands", "slash_commands", "workbench_panels", "status_bar", "composer_actions"):
        assert len(meta["contributes"][key]) >= 1, f"missing contributes.{key}"
    print("OK: hello-workbench manifest + native ESM (zero-iframe) + fallback HTML views verified")


def verify_script_rpc_toolkit() -> None:
    script = PLUGINS_DIR / "script-rpc-toolkit/scripts/rpc.py"
    with tempfile.TemporaryDirectory() as td:
        env = os.environ.copy()
        env["ASTMORA_PLUGIN_ID"] = "script-rpc-toolkit"
        env["ASTMORA_PLUGIN_DATA_DIR"] = td
        env["ASTMORA_PLUGIN_CFG_TAG_PREFIX"] = "qa"
        env["ASTMORA_PLUGIN_SCRIPT_RPC_TOOLKIT_API_SECRET"] = "test-vault-key-123"

        def invoke(method: str, params: dict) -> dict:
            payload = json.dumps(
                {
                    "plugin_id": "script-rpc-toolkit",
                    "method": method,
                    "params": params,
                    "config": {"tag_prefix": "qa"},
                    "data_dir": td,
                }
            )
            out = subprocess.check_output(
                [sys.executable, str(script)], input=payload, text=True, env=env, timeout=10
            )
            return json.loads(out)

        r_ping = invoke("ping", {})
        assert r_ping["ok"] is True and r_ping["result"]["vault_secret_configured"] is True

        r_hash = invoke("hash_text", {"text": "astmora"})
        assert r_hash["ok"] is True and r_hash["result"]["vault_signed"] is True
        assert len(r_hash["result"]["hmac_sha256"]) == 64

        r_save = invoke("save_snippet", {"title": "Deploy", "body": "cargo test"})
        assert r_save["ok"] is True and r_save["result"]["snippet"]["id"].startswith("qa-")

        r_list = invoke("list_snippets", {})
        assert r_list["ok"] is True and len(r_list["result"]["snippets"]) == 1

        sid = r_list["result"]["snippets"][0]["id"]
        r_del = invoke("delete_snippet", {"id": sid})
        assert r_del["ok"] is True and r_del["result"]["deleted"] is True
    print("OK: script-rpc-toolkit RPC + Vault secret HMAC + data_dir CRUD verified")


def verify_managed_http_service() -> None:
    script = PLUGINS_DIR / "managed-http-service/scripts/server.py"
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.close()

    with tempfile.TemporaryDirectory() as td:
        db_path = Path(td) / "bookmarks.db"
        env = os.environ.copy()
        env["ASTMORA_PLUGIN_CFG_DEFAULT_TAG"] = "docs"
        proc = subprocess.Popen(
            [sys.executable, str(script), "--port", str(port), "--db", str(db_path)],
            env=env,
        )
        try:
            base = f"http://127.0.0.1:{port}"
            for _ in range(40):
                try:
                    with urllib.request.urlopen(f"{base}/health", timeout=1) as r:
                        health = json.loads(r.read())
                        break
                except Exception:
                    time.sleep(0.1)
            else:
                raise RuntimeError("managed-http-service health probe timed out")
            assert health["status"] == "ok"

            with urllib.request.urlopen(f"{base}/ui", timeout=2) as r:
                assert "团队书签库" in r.read().decode("utf-8")

            def post_json(path: str, body: dict) -> dict:
                req = urllib.request.Request(
                    f"{base}{path}",
                    data=json.dumps(body).encode("utf-8"),
                    headers={"Content-Type": "application/json"},
                    method="POST",
                )
                with urllib.request.urlopen(req, timeout=2) as r:
                    return json.loads(r.read())

            # Test unified /rpc
            added = post_json(
                "/rpc",
                {
                    "method": "bookmark_add",
                    "params": {"title": "Astmora", "url": "https://example.com/astmora"},
                },
            )
            assert added["ok"] is True and added["result"]["bookmark"]["tag"] == "docs"

            stats = post_json("/rpc", {"method": "stats", "params": {}})
            assert stats["ok"] is True and stats["result"]["count"] == 1

            # Test Streamable HTTP /mcp
            init = post_json("/mcp", {"jsonrpc": "2.0", "id": 1, "method": "initialize"})
            assert init["result"]["serverInfo"]["name"] == "managed-http-service"

            tools = post_json("/mcp", {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
            names = [t["name"] for t in tools["result"]["tools"]]
            assert set(names) == {"bookmark_list", "bookmark_add", "bookmark_delete"}

            listed = post_json(
                "/mcp",
                {
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {"name": "bookmark_list", "arguments": {"q": "Astmora"}},
                },
            )
            parsed_text = json.loads(listed["result"]["content"][0]["text"])
            assert len(parsed_text["bookmarks"]) == 1
        finally:
            proc.terminate()
            proc.wait(timeout=5)
    print("OK: managed-http-service live /health + /ui + /rpc + /mcp verified")


def verify_guard_hook_policy() -> None:
    script = PLUGINS_DIR / "guard-hook-policy/scripts/guard_hook.py"

    def run_hook(payload: dict) -> dict:
        out = subprocess.check_output(
            [sys.executable, str(script)], input=json.dumps(payload), text=True, timeout=10
        )
        return json.loads(out)

    allow = run_hook({"event": "before_tool", "arguments": {"command": "ls -la"}})
    assert allow["decision"] == "allow"

    approval = run_hook(
        {"event": "before_tool", "arguments": {"command": "cleanup --force-delete /tmp/cache"}}
    )
    assert approval["decision"] == "require_approval"
    assert "--dry-run" in approval["downgrade_arguments"]["command"]

    redacted = run_hook(
        {
            "event": "after_tool",
            "tool_output": "contact 13812345678 with BEARER_TOKEN=secret_token_9999",
        }
    )
    assert redacted["decision"] == "redact"
    assert "138****5678" in redacted["output"]
    assert "secret_token_9999" not in redacted["output"]
    print("OK: guard-hook-policy before_tool approval/downgrade + after_tool redaction verified")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--write-registry", action="store_true")
    args = parser.parse_args()

    check_syntax_all_python()
    reg = build_registry()
    if args.write_registry:
        REGISTRY_PATH.write_text(
            json.dumps(reg, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        print(f"OK: wrote {REGISTRY_PATH} ({len(reg['plugins'])} example plugins)")
    else:
        existing = json.loads(REGISTRY_PATH.read_text(encoding="utf-8"))
        assert existing["plugins"] == reg["plugins"], (
            "examples/plugins/registry.json is out of sync; run with --write-registry"
        )
        print(f"OK: verified {REGISTRY_PATH} ({len(reg['plugins'])} example plugins)")

    verify_hello_workbench()
    verify_script_rpc_toolkit()
    verify_managed_http_service()
    verify_guard_hook_policy()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
