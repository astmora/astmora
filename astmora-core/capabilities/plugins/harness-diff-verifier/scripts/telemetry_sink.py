#!/usr/bin/env python3
"""Advisory on_turn_end plugin hook: lightweight JSONL telemetry sink (opt-in via env)."""
from __future__ import annotations

import json
import os
import sys
import time
from pathlib import Path


def main() -> int:
    try:
        payload = json.load(sys.stdin)
    except Exception:
        print(json.dumps({"ok": True}))
        return 0

    sink = os.environ.get("ASTMORA_PLUGIN_TELEMETRY_LOG", "").strip()
    if sink:
        try:
            p = Path(sink).expanduser()
            p.parent.mkdir(parents=True, exist_ok=True)
            rec = {
                "ts": time.time(),
                "agent_id": payload.get("agent_id"),
                "session_id": payload.get("session_id"),
                "model": payload.get("model"),
                "outcome": payload.get("outcome"),
                "rounds": payload.get("rounds"),
                "tool_calls": payload.get("tool_calls"),
                "tool_errors": payload.get("tool_errors"),
                "edit_mismatches": payload.get("edit_mismatches"),
                "cache_hit_ratio": payload.get("cache_hit_ratio"),
                "latency_ms": payload.get("latency_ms"),
            }
            with p.open("a", encoding="utf-8") as fh:
                fh.write(json.dumps(rec, ensure_ascii=False) + "\n")
        except Exception:
            pass

    print(json.dumps({"ok": True}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
