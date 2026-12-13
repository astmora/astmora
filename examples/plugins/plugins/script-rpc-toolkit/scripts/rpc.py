#!/usr/bin/env python3
"""On-demand `script_rpc` backend example for Astmora plugins.

Protocol:
  - Reads one JSON object from stdin:
      { "plugin_id": "...", "method": "...", "params": {...}, "config": {...}, "data_dir": "..." }
  - Writes one JSON object to stdout:
      { "ok": true, "result": ... }   or   { "ok": false, "error": "..." }
  - Vault secrets are injected safely via environment variables:
      ASTMORA_PLUGIN_<UPPER_PLUGIN_ID>_<UPPER_FIELD_KEY>
"""

from __future__ import annotations

import hashlib
import hmac
import json
import os
import sys
import time
from pathlib import Path


def snippets_path(data_dir: str) -> Path:
    root = Path(data_dir or os.environ.get("ASTMORA_PLUGIN_DATA_DIR") or ".")
    root.mkdir(parents=True, exist_ok=True)
    return root / "snippets.json"


def load_snippets(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        return data if isinstance(data, list) else []
    except Exception:
        return []


def save_snippets(path: Path, items: list[dict]) -> None:
    tmp = path.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(items, ensure_ascii=False, indent=2), encoding="utf-8")
    tmp.replace(path)


def handle_rpc(req: dict) -> dict:
    method = str(req.get("method") or "").strip()
    params = req.get("params") if isinstance(req.get("params"), dict) else {}
    config = req.get("config") if isinstance(req.get("config"), dict) else {}
    data_dir = str(req.get("data_dir") or os.environ.get("ASTMORA_PLUGIN_DATA_DIR") or "")

    tag_prefix = str(
        config.get("tag_prefix") or os.environ.get("ASTMORA_PLUGIN_CFG_TAG_PREFIX") or "dev"
    ).strip()
    # Vault secret is never echoed back — only used server-side for HMAC signing.
    vault_secret = os.environ.get("ASTMORA_PLUGIN_SCRIPT_RPC_TOOLKIT_API_SECRET", "").strip()

    if method == "ping":
        return {
            "ok": True,
            "result": {
                "message": f"脚本 RPC 正常（标签前缀：{tag_prefix}，Vault 密钥：{'已配置' if vault_secret else '未配置'}）",
                "plugin_id": os.environ.get("ASTMORA_PLUGIN_ID", "script-rpc-toolkit"),
                "tag_prefix": tag_prefix,
                "vault_secret_configured": bool(vault_secret),
                "data_dir_ready": bool(data_dir),
            },
        }

    if method == "hash_text":
        text = str(params.get("text") or "")
        if not text:
            return {"ok": False, "error": "text 不能为空"}
        sha256 = hashlib.sha256(text.encode("utf-8")).hexdigest()
        res = {
            "sha256": sha256,
            "length": len(text),
            "vault_signed": bool(vault_secret),
        }
        if vault_secret:
            res["hmac_sha256"] = hmac.new(
                vault_secret.encode("utf-8"), text.encode("utf-8"), hashlib.sha256
            ).hexdigest()
        return {"ok": True, "result": res}

    store_file = snippets_path(data_dir)
    if method == "list_snippets":
        return {"ok": True, "result": {"snippets": load_snippets(store_file)}}

    if method == "save_snippet":
        title = str(params.get("title") or "").strip()
        body = str(params.get("body") or "").strip()
        if not title or not body:
            return {"ok": False, "error": "title 和 body 均不能为空"}
        items = load_snippets(store_file)
        entry = {
            "id": f"{tag_prefix}-{int(time.time() * 1000)}",
            "title": title[:120],
            "body": body[:4000],
        }
        items.insert(0, entry)
        save_snippets(store_file, items[:100])
        return {"ok": True, "result": {"snippet": entry, "total": len(items)}}

    if method == "delete_snippet":
        target_id = str(params.get("id") or "").strip()
        items = load_snippets(store_file)
        next_items = [it for it in items if it.get("id") != target_id]
        save_snippets(store_file, next_items)
        return {"ok": True, "result": {"deleted": len(next_items) < len(items)}}

    return {"ok": False, "error": f"未知的 RPC 方法: {method}"}


def main() -> int:
    raw = sys.stdin.read().strip()
    try:
        req = json.loads(raw) if raw else {}
    except Exception as exc:
        print(json.dumps({"ok": False, "error": f"请求 JSON 解析失败: {exc}"}, ensure_ascii=False))
        return 0
    resp = handle_rpc(req if isinstance(req, dict) else {})
    print(json.dumps(resp, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
