#!/usr/bin/env python3
"""QQ Mail L2 HTTP service: /health and /rpc. Auth codes never leave the process."""
from __future__ import annotations

import sys
from pathlib import Path
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from _astmora_sdk import (  # noqa: E402
    HttpPluginContext,
    PluginRuntimeEnv,
    serve_http_plugin,
)
from mail_client import MailClient, MailError  # noqa: E402


def _bool(raw: Any, default: bool = False) -> bool:
    if isinstance(raw, bool):
        return raw
    if raw is None or raw == "":
        return default
    return str(raw).strip().lower() in ("1", "true", "yes", "on")


def _int(raw: Any, default: int) -> int:
    try:
        return int(str(raw).strip())
    except (TypeError, ValueError):
        return default


def _call(fn: Any) -> dict[str, Any]:
    try:
        return fn()
    except MailError as exc:
        return {"ok": False, "error_code": exc.error_code, "message": exc.message}


def build_rpc(client: MailClient) -> dict[str, Any]:
    def account_status(_p: dict[str, Any], _c: HttpPluginContext) -> dict[str, Any]:
        return client.status()

    def account_verify(_p: dict[str, Any], _c: HttpPluginContext) -> dict[str, Any]:
        return _call(client.verify)

    def mail_folders(_p: dict[str, Any], _c: HttpPluginContext) -> dict[str, Any]:
        return _call(client.folders)

    def mail_unread(p: dict[str, Any], _c: HttpPluginContext) -> dict[str, Any]:
        return _call(lambda: client.unread_count(str(p.get("folder") or "INBOX")))

    def mail_list(p: dict[str, Any], _c: HttpPluginContext) -> dict[str, Any]:
        return _call(lambda: client.list_messages(
            folder=str(p.get("folder") or "INBOX"),
            limit=_int(p.get("limit"), 20),
            offset=_int(p.get("offset"), 0),
            unread_only=_bool(p.get("unread_only"), False),
        ))

    def mail_get(p: dict[str, Any], _c: HttpPluginContext) -> dict[str, Any]:
        return _call(lambda: client.get_message(str(p.get("folder") or "INBOX"), str(p.get("uid") or "")))

    def mail_search(p: dict[str, Any], _c: HttpPluginContext) -> dict[str, Any]:
        return _call(lambda: client.search(
            keyword=str(p.get("keyword") or ""),
            folder=str(p.get("folder") or "INBOX"),
            limit=_int(p.get("limit"), 20),
        ))

    def mail_set_read(p: dict[str, Any], _c: HttpPluginContext) -> dict[str, Any]:
        return _call(lambda: client.set_read(
            str(p.get("folder") or "INBOX"), str(p.get("uid") or ""), _bool(p.get("read"), True)
        ))

    def mail_send(p: dict[str, Any], _c: HttpPluginContext) -> dict[str, Any]:
        return _call(lambda: client.send(p))

    return {
        "account.status": account_status,
        "account.verify": account_verify,
        "mail.folders": mail_folders,
        "mail.unread_count": mail_unread,
        "mail.list": mail_list,
        "mail.get": mail_get,
        "mail.search": mail_search,
        "mail.set_read": mail_set_read,
        "mail.send": mail_send,
    }


def main() -> None:
    runtime = PluginRuntimeEnv.from_env()
    client = MailClient(runtime)

    def on_health(_ctx: HttpPluginContext) -> dict[str, Any]:
        status = client.status()
        return {"configured": status.get("configured"), "email": status.get("email") or ""}

    serve_http_plugin(
        name="qq-mail",
        version="1.0.0",
        rpc=build_rpc(client),
        on_health=on_health,
        env=runtime,
    )


if __name__ == "__main__":
    main()
