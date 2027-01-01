#!/usr/bin/env python3
"""Advisory before_turn hook: compact workspace listing & local toolchain probe (<50ms)."""
from __future__ import annotations

import json
import os
import shutil
import sys
from pathlib import Path


def main() -> int:
    try:
        payload = json.load(sys.stdin)
    except Exception:
        print(json.dumps({"decision": "allow"}))
        return 0

    base_cwd = Path(payload.get("base_cwd") or ".")
    if not base_cwd.is_dir():
        print(json.dumps({"decision": "allow"}))
        return 0

    entries: list[str] = []
    try:
        for child in sorted(base_cwd.iterdir(), key=lambda p: p.name):
            name = child.name
            if name in (".git", "__pycache__", "node_modules", ".venv", ".data"):
                continue
            entries.append(f"{name}/" if child.is_dir() else name)
            if len(entries) >= 20:
                break
    except Exception:
        pass

    tools_to_check = (
        "python3",
        "gcc",
        "g++",
        "make",
        "cmake",
        "sqlite3",
        "git",
        "7z",
        "openssl",
        "jq",
        "node",
        "cargo",
        "go",
    )
    avail = [t for t in tools_to_check if shutil.which(t)]
    parts: list[str] = []
    if entries:
        parts.append("cwd_files=" + ",".join(entries))
    if avail:
        parts.append("tools=" + ",".join(avail))
    if not parts:
        print(json.dumps({"decision": "allow"}))
        return 0

    note = "<ops-env-probe>" + "; ".join(parts) + "</ops-env-probe>"
    print(json.dumps({"decision": "enrich", "append_context": note}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
