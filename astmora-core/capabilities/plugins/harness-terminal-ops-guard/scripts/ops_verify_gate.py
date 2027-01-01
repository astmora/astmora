#!/usr/bin/env python3
"""Advisory before_finish hook: fast shell/Python syntax check on modified/new scripts in cwd."""
from __future__ import annotations

import ast
import json
import subprocess
import sys
import time
from pathlib import Path


def main() -> int:
    try:
        payload = json.load(sys.stdin)
    except Exception:
        print(json.dumps({"decision": "accept"}))
        return 0

    base_cwd = Path(payload.get("base_cwd") or ".")
    if not base_cwd.is_dir():
        print(json.dumps({"decision": "accept"}))
        return 0

    cutoff = time.time() - 600.0
    issues: list[str] = []
    checked = 0
    try:
        for p in sorted(base_cwd.rglob("*")):
            if checked >= 20:
                break
            if not p.is_file():
                continue
            if any(part in (".git", "__pycache__", "node_modules", ".venv", ".data") for part in p.parts):
                continue
            try:
                st = p.stat()
            except OSError:
                continue
            if st.st_mtime < cutoff or st.st_size > 512 * 1024:
                continue
            rel = str(p.relative_to(base_cwd))
            if p.suffix == ".py":
                checked += 1
                try:
                    ast.parse(p.read_text(encoding="utf-8", errors="replace"), filename=rel)
                except SyntaxError as exc:
                    issues.append(f"{rel}:{exc.lineno}: {exc.msg}")
            elif p.suffix == ".sh":
                checked += 1
                try:
                    proc = subprocess.run(
                        ["bash", "-n", str(p)],
                        capture_output=True,
                        text=True,
                        timeout=1.0,
                        check=False,
                    )
                    if proc.returncode != 0:
                        err_line = (proc.stderr or proc.stdout).strip().splitlines()[:1]
                        issues.append(f"{rel}: {err_line[0] if err_line else 'bash -n failed'}")
                except Exception:
                    pass
    except Exception:
        pass

    if issues:
        nudge = (
            "[Plugin ops-guard] Syntax error detected in recently modified script(s): "
            + "; ".join(issues[:4])
            + ". Fix the syntax error and re-verify your output before concluding."
        )
        print(json.dumps({"decision": "continue", "nudge": nudge}))
        return 0

    print(json.dumps({"decision": "accept"}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
