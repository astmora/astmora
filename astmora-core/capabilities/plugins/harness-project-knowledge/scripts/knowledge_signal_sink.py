#!/usr/bin/env python3
"""Advisory on_turn_end hook: emits 0-token curation signals for idle `brain-ops` reflection."""
from __future__ import annotations

import json
import os
import sys
import time
from pathlib import Path


def _detect_project_slug(workspace_root: str, base_cwd: str) -> str | None:
    try:
        ws = Path(workspace_root).resolve()
        cwd = Path(base_cwd).resolve()
        rel = cwd.relative_to(ws / "projects")
        slug = rel.parts[0] if rel.parts else ""
        if slug and not slug.startswith(".") and not slug.startswith("_"):
            return slug
    except Exception:
        pass
    return None


def main() -> int:
    try:
        payload = json.load(sys.stdin)
    except Exception:
        print(json.dumps({"ok": True}))
        return 0

    tool_calls = int(payload.get("tool_calls") or 0)
    tool_errors = int(payload.get("tool_errors") or 0)
    if tool_calls < 6 and tool_errors < 2:
        print(json.dumps({"ok": True}))
        return 0

    workspace_root = str(payload.get("workspace_root") or "")
    base_cwd = str(payload.get("base_cwd") or "")
    slug = _detect_project_slug(workspace_root, base_cwd)
    if not slug:
        print(json.dumps({"ok": True}))
        return 0

    sink = os.environ.get("ASTMORA_KNOWLEDGE_SIGNAL_LOG", "").strip()
    if not sink and workspace_root:
        sink = str(Path(workspace_root) / "_ai" / "telemetry" / "knowledge_signals.jsonl")

    if sink:
        try:
            p = Path(sink).expanduser()
            p.parent.mkdir(parents=True, exist_ok=True)
            rec = {
                "ts": time.time(),
                "project": slug,
                "agent_id": payload.get("agent_id"),
                "session_id": payload.get("session_id"),
                "outcome": payload.get("outcome"),
                "tool_calls": tool_calls,
                "tool_errors": tool_errors,
            }
            with p.open("a", encoding="utf-8") as fh:
                fh.write(json.dumps(rec, ensure_ascii=False) + "\n")
        except Exception:
            pass

    print(json.dumps({"ok": True}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
