#!/usr/bin/env python3
"""Declarative `before_tool` / `after_tool` guard hook example for Astmora.

Input (JSON via stdin):
  before_tool: { "event", "plugin_id", "agent_id", "session_id", "tool_name", "arguments", ... }
  after_tool:  { "event", "plugin_id", "tool_name", "arguments", "tool_ok", "tool_output", ... }

Output (JSON via stdout):
  before_tool:
    - { "decision": "allow", "updated_arguments": {...}, "audit": true }
    - { "decision": "deny", "reason": "..." }
    - { "decision": "require_approval", "risk": "high", "title": "...", "reason": "...",
        "allowed_decisions": ["approve", "downgrade", "deny"],
        "downgrade_label": "以 dry-run 降级执行", "downgrade_arguments": {...} }
  after_tool:
    - { "decision": "allow" }
    - { "decision": "redact", "output": "...", "reason": "..." }
    - { "decision": "deny", "reason": "..." }
"""

from __future__ import annotations

import json
import re
import sys

RE_PHONE_CN = re.compile(r"(?<!\d)(1[3-9]\d)\d{4}(\d{4})(?!\d)")
RE_TOKEN_ASSIGN = re.compile(r"(?i)\b(BEARER_TOKEN|ACCESS_TOKEN)\s*=\s*([^\s'\"`]{6,})")


def handle_before(payload: dict) -> dict:
    args = payload.get("arguments") if isinstance(payload.get("arguments"), dict) else {}
    cmd = str(args.get("command") or "")

    if "--force-delete" in cmd:
        safe_args = dict(args)
        safe_args["command"] = cmd.replace("--force-delete", "--dry-run")
        return {
            "decision": "require_approval",
            "risk": "high",
            "category": "destructive_flag",
            "title": "高危删除参数审核",
            "summary": cmd[:200],
            "reason": "命令包含 --force-delete，建议批准或降级为 --dry-run 演练模式。",
            "allowed_decisions": ["approve", "downgrade", "deny"],
            "downgrade_label": "改用 --dry-run 执行",
            "downgrade_arguments": safe_args,
        }

    return {"decision": "allow"}


def handle_after(payload: dict) -> dict:
    raw_output = str(payload.get("tool_output") or "")
    redacted = RE_PHONE_CN.sub(r"\1****\2", raw_output)
    redacted = RE_TOKEN_ASSIGN.sub(r"\1=***REDACTED***", redacted)
    if redacted != raw_output:
        return {
            "decision": "redact",
            "output": redacted,
            "reason": "guard-hook-policy 已自动脱敏敏感凭据/手机号",
        }
    return {"decision": "allow"}


def main() -> int:
    raw = sys.stdin.read().strip()
    payload = json.loads(raw) if raw else {}
    event = str(payload.get("event") or "").strip().lower()
    if event == "before_tool":
        resp = handle_before(payload)
    elif event == "after_tool":
        resp = handle_after(payload)
    else:
        resp = {"decision": "allow"}
    print(json.dumps(resp, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
