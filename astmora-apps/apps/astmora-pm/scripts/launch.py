#!/usr/bin/env python3
"""Managed runtime launcher for the unified `astmora-pm` plugin.

Locates the compiled `astmora-pm` binary (via `ASTMORA_PM_BIN`, `PATH`, or
workspace build output) and execs it directly so Astmora's generic
PluginRuntimeSupervisor owns the service process lifecycle cleanly.
"""

from __future__ import annotations

import os
import shutil
import sys
from pathlib import Path


def binary_names() -> list[str]:
    return ["astmora-pm.exe", "astmora-pm"] if os.name == "nt" else ["astmora-pm"]


def find_pm_binary() -> Path | None:
    for env_key in ("ASTMORA_PLUGIN_CFG_BIN_PATH", "ASTMORA_PM_BIN"):
        explicit = os.environ.get(env_key, "").strip()
        if explicit:
            p = Path(explicit)
            if p.is_file():
                return p

    for name in binary_names():
        found = shutil.which(name)
        if found:
            return Path(found)

    bin_dir = os.environ.get("ASTMORA_BIN_DIR", "").strip()
    if bin_dir:
        for name in binary_names():
            cand = Path(bin_dir) / name
            if cand.is_file():
                return cand

    plugin_dir = Path(os.environ.get("ASTMORA_PLUGIN_DIR") or Path(__file__).resolve().parent.parent)
    cwd = Path.cwd()
    search_roots: list[Path] = [cwd, *cwd.parents, plugin_dir, *plugin_dir.parents]

    seen: set[Path] = set()
    for root in search_roots:
        for rel in (
            Path("astmora-pm/target/release"),
            Path("astmora-pm/target/debug"),
            Path("bin"),
        ):
            base = root / rel
            if base in seen or not base.is_dir():
                continue
            seen.add(base)
            for name in binary_names():
                cand = base / name
                if cand.is_file():
                    return cand
    return None


def main() -> int:
    binary = find_pm_binary()
    if binary is None:
        sys.stderr.write(
            "astmora-pm binary not found. Build it once with:\n"
            "  cargo build --release --manifest-path astmora-pm/Cargo.toml\n"
            "or put `astmora-pm` on PATH / set ASTMORA_PM_BIN.\n"
        )
        return 127

    port = os.environ.get("ASTMORA_PLUGIN_PORT", "").strip()
    data_dir = os.environ.get("ASTMORA_PLUGIN_DATA_DIR", "").strip()
    args = [str(binary)]
    if port:
        args.extend(["--bind", f"127.0.0.1:{port}"])
    if data_dir:
        args.extend(["--db", str(Path(data_dir) / "pm.db")])

    os.execv(str(binary), args)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
