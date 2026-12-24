#!/usr/bin/env python3
"""Zero-dependency L1 on-demand `script_rpc` backend for `backbrain-evolution`.

Runs on demand (no resident daemon process, no open port, no duplicate MCP tool layer),
bridging the zero-iframe native UI (`ui/entry.mjs`, `ui/panel.mjs`) across single-host
and cross-host P2P clients directly to Host A's `/api/autonomy/*` REST APIs.
"""

from __future__ import annotations

import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
from typing import Any


def host_server_url() -> str:
    raw = (os.environ.get("ASTMORA_SERVER_URL") or "http://127.0.0.1:8000").strip()
    return raw.rstrip("/")


def call_host_api(
    method: str,
    path: str,
    payload: dict[str, Any] | None = None,
    query: dict[str, Any] | None = None,
    timeout: float = 12.0,
) -> dict[str, Any]:
    base = host_server_url()
    url = f"{base}{path}"
    if query:
        filtered = {k: str(v) for k, v in query.items() if v is not None and str(v) != ""}
        if filtered:
            url = f"{url}?{urllib.parse.urlencode(filtered)}"

    data = None
    headers = {"Accept": "application/json"}
    if payload is not None:
        data = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        headers["Content-Type"] = "application/json"

    req = urllib.request.Request(url, data=data, headers=headers, method=method.upper())
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            parsed = json.loads(raw) if raw.strip() else {}
            return parsed if isinstance(parsed, dict) else {"data": parsed}
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", errors="replace")
        try:
            err_obj = json.loads(body)
            msg = err_obj.get("error") or body or f"HTTP {exc.code}"
        except Exception:
            msg = body or f"HTTP {exc.code}"
        raise RuntimeError(f"host API {method} {path} failed ({exc.code}): {msg}") from exc
    except Exception as exc:
        raise RuntimeError(f"host API {method} {path} error: {exc}") from exc


def handle_rpc(req: dict[str, Any]) -> dict[str, Any]:
    method = str(req.get("method") or "").strip()
    params = req.get("params") if isinstance(req.get("params"), dict) else {}

    try:
        if method in ("overview", "get_overview"):
            res = call_host_api("GET", "/api/autonomy/overview")
        elif method in ("scan_opportunities", "opportunities"):
            res = call_host_api("GET", "/api/autonomy/evolution/opportunities")
        elif method == "list_proposals":
            res = call_host_api(
                "GET",
                "/api/autonomy/proposals",
                query={"status": params.get("status"), "limit": params.get("limit", 30)},
            )
        elif method == "approve_proposal":
            pid = urllib.parse.quote(
                str(params.get("id") or params.get("proposal_id") or "").strip(), safe=""
            )
            if not pid:
                raise ValueError("proposal id is required")
            res = call_host_api(
                "POST",
                f"/api/autonomy/proposals/{pid}/approve",
                payload={"note": params.get("note")},
            )
        elif method == "dismiss_proposal":
            pid = urllib.parse.quote(
                str(params.get("id") or params.get("proposal_id") or "").strip(), safe=""
            )
            if not pid:
                raise ValueError("proposal id is required")
            res = call_host_api(
                "POST",
                f"/api/autonomy/proposals/{pid}/dismiss",
                payload={"defer": bool(params.get("defer", False)), "note": params.get("note")},
            )
        elif method == "verify_proposal":
            pid = urllib.parse.quote(
                str(params.get("id") or params.get("proposal_id") or "").strip(), safe=""
            )
            if not pid:
                raise ValueError("proposal id is required")
            res = call_host_api(
                "POST",
                f"/api/autonomy/proposals/{pid}/verify",
                payload={
                    "verified": bool(params.get("verified", True)),
                    "note": params.get("note"),
                },
            )
        elif method == "rollback_gene":
            gid = urllib.parse.quote(str(params.get("gene_id") or "").strip(), safe="")
            if not gid:
                raise ValueError("gene_id is required")
            res = call_host_api("POST", f"/api/autonomy/genes/{gid}/rollback", payload={})
        elif method == "patrol":
            res = call_host_api(
                "POST",
                "/api/autonomy/evolution/patrol",
                payload={
                    "reason": params.get("reason") or "plugin_manual_patrol",
                    "force": bool(params.get("force", True)),
                },
            )
        else:
            return {"ok": False, "error": f"unknown rpc method: {method}"}
        return {"ok": True, "result": res}
    except Exception as exc:
        return {"ok": False, "error": str(exc)}


def main() -> int:
    raw = sys.stdin.read()
    try:
        req = json.loads(raw) if raw.strip() else {}
    except Exception as exc:
        sys.stdout.write(json.dumps({"ok": False, "error": f"invalid JSON: {exc}"}))
        return 0
    if not isinstance(req, dict):
        sys.stdout.write(json.dumps({"ok": False, "error": "RPC payload must be a JSON object"}))
        return 0
    out = handle_rpc(req)
    sys.stdout.write(json.dumps(out, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
