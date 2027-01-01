#!/usr/bin/env python3
"""Advisory before_finish harness plugin hook: fast patch hygiene & syntax sanity check."""
from __future__ import annotations

import ast
import json
import subprocess
import sys
from pathlib import Path


def main() -> int:
    try:
        payload = json.load(sys.stdin)
    except Exception:
        print(json.dumps({"decision": "accept"}))
        return 0

    base_cwd = Path(payload.get("base_cwd") or ".")
    if not (base_cwd / ".git").exists():
        print(json.dumps({"decision": "accept"}))
        return 0

    try:
        proc = subprocess.run(
            ["git", "diff", "--name-only"],
            cwd=str(base_cwd),
            capture_output=True,
            text=True,
            timeout=1.5,
            check=False,
        )
    except Exception:
        print(json.dumps({"decision": "accept"}))
        return 0

    changed = [line.strip() for line in proc.stdout.splitlines() if line.strip()]
    syntax_errors: list[str] = []
    for rel in changed[:12]:
        if not rel.endswith(".py"):
            continue
        fp = base_cwd / rel
        if not fp.is_file() or fp.stat().st_size > 512 * 1024:
            continue
        try:
            ast.parse(fp.read_text(encoding="utf-8", errors="replace"), filename=rel)
        except SyntaxError as exc:
            syntax_errors.append(f"{rel}:{exc.lineno}: {exc.msg}")

    if syntax_errors:
        nudge = (
            "[Plugin diff-verifier] Python syntax error detected in modified file(s): "
            + "; ".join(syntax_errors[:4])
            + ". Fix the syntax error and re-run verification tests before concluding."
        )
        print(json.dumps({"decision": "continue", "nudge": nudge}))
        return 0

    print(json.dumps({"decision": "accept"}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
