#!/usr/bin/env python3
"""Cross-client HTTP API contract verifier for Astmora.

Extracts all mounted Axum routes from `astmora-app/server/src` and verifies that
every literal `/api/...` path referenced by the Web UI (`clients/app/src`) and
Android client (`clients/app/android/app/src/main/kotlin`) resolves to a valid
mounted server route (or an explicitly documented dev/local middleware route).

Zero third-party dependencies (Python 3 stdlib only). Exits non-zero on drift.
"""

from __future__ import annotations

import pathlib
import re
import sys
from dataclasses import dataclass

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
SERVER_SRC = REPO_ROOT / "astmora-app" / "server" / "src"
WEB_SRC = REPO_ROOT / "astmora-app" / "clients" / "app" / "src"
ANDROID_ROOT = REPO_ROOT / "astmora-app" / "clients" / "app" / "android" / "app" / "src" / "main"

# Routes intentionally served outside `astmora-server`'s main HTTP router
# (e.g. Vite dev middleware or legacy local-host desktop bridge).
EXPLICIT_NON_SERVER_PREFIXES = (
    "/api/desktop/screenshot",  # Vite dev/desktop screenshot middleware (vite.config.ts)
    "/api/desktop/connect",  # Local-host desktop launcher bridge (vite-write-guard.ts / desktop-link.ts)
)

ROUTE_CALL_RE = re.compile(r'\.route\(\s*"([^"]+)"', re.MULTILINE)
TS_API_CALL_RE = re.compile(
    r"""(?:apiUrl|fetch|wsUrl|new\s+WebSocket)\s*\(\s*(['"`])(/api/[^'"`\n]+)\1"""
)
# Matches Kotlin strings representing Astmora server paths:
# `"/api/..."`, `"$base/api/..."`, `"$wsBase/api/..."`, `"$wsOrigin/api/..."`, `"http://$ip:$port/api/..."`
# Deliberately excludes external third-party URLs like `"https://ark.cn-beijing.volces.com/api/v3"`.
KT_API_RE = re.compile(
    r'"(?:(?:\$\{?[\w.]+\}?|http://\$[^"\s]+))?(/api/[^"\s]+)"'
)


@dataclass(frozen=True)
class CompiledRoute:
    raw: str
    source: str
    regex: re.Pattern[str]


def compile_axum_route(path: str, source: str) -> CompiledRoute:
    """Convert an Axum route template (e.g. `/api/agent/{id}/files/{*rest}`) to regex."""
    norm = path.rstrip("/") or "/"
    parts = norm.split("/")
    out: list[str] = []
    for part in parts:
        if not part:
            continue
        if part.startswith("{*") and part.endswith("}"):
            out.append(".+")
        elif (part.startswith("{") and part.endswith("}")) or part.startswith(":"):
            out.append("[^/]+")
        else:
            out.append(re.escape(part))
    pattern = "^/" + "/".join(out) + "/?$"
    return CompiledRoute(raw=norm, source=source, regex=re.compile(pattern))


def collect_server_routes() -> list[CompiledRoute]:
    sources: list[tuple[pathlib.Path, str]] = [
        (SERVER_SRC / "http" / "mod.rs", ""),
        (SERVER_SRC / "library" / "router.rs", "/api/library"),
        (SERVER_SRC / "apps" / "router.rs", "/api/apps"),
        (SERVER_SRC / "http" / "workbench_apps.rs", "/api/apps"),
        (SERVER_SRC / "web_access.rs", ""),
    ]
    routes: list[CompiledRoute] = []
    seen: set[str] = set()
    for file_path, prefix in sources:
        if not file_path.exists():
            continue
        text = file_path.read_text(encoding="utf-8")
        # Ignore unit tests at bottom of file when scanning routes.
        cfg_test = text.find("#[cfg(test)]")
        if cfg_test != -1:
            text = text[:cfg_test]
        for match in ROUTE_CALL_RE.finditer(text):
            raw_path = match.group(1)
            if prefix:
                if raw_path == "/":
                    full_path = prefix
                elif raw_path.startswith(prefix):
                    full_path = raw_path
                else:
                    full_path = prefix.rstrip("/") + "/" + raw_path.lstrip("/")
            else:
                full_path = raw_path
            if full_path not in seen:
                seen.add(full_path)
                rel = str(file_path.relative_to(REPO_ROOT))
                routes.append(compile_axum_route(full_path, rel))
    return routes


def normalize_client_template(raw: str) -> str | None:
    """Turn a TS/Kotlin interpolated URL template into a probe path for matching."""
    # Strip query string and fragment first
    path = raw.split("?", 1)[0].split("#", 1)[0].strip()
    if not path.startswith("/api/"):
        return None
    # Skip bare prefix checks like `/api/plugins/`
    if path.endswith("/") and "${" not in path and "$" not in path:
        return None
    # Strip trailing query/suffix/action interpolations directly glued onto a segment
    # e.g. `/api/groups${qs}`, `/api/board${suffix}`, `/api/files${action}`, `/api/control/devices$qs`
    path = re.sub(
        r"\$\{(?:qs|query|suffix|params|search|action|subpath|tail|rest|ext)(?:\b[^}]*)?\}?$",
        "",
        path,
    )
    path = re.sub(r"\$(?:qs|query|suffix|params|queryString)\b.*$", "", path)
    # Strip unclosed ternary query string tail left after splitting at `?`, e.g. `/api/browser/logs${qs `
    path = re.sub(r"\$\{[^}]*$", "", path)
    # Replace remaining balanced `${...}` or `$ident` path parameters with a placeholder segment
    path = re.sub(r"\$\{[^}]+\}", "__PARAM__", path)
    path = re.sub(r"\$[A-Za-z_][A-Za-z0-9_]*", "__PARAM__", path)
    # Strip trailing non-path punctuation (e.g. from prose/markdown inside Kotlin doc strings)
    path = path.rstrip(".,;:)`]'\"").rstrip("/")
    path = re.sub(r"/+", "/", path)
    if path == "/api":
        return None
    return path


def is_ignored_path(path: str) -> bool:
    for prefix in EXPLICIT_NON_SERVER_PREFIXES:
        if path == prefix or path.startswith(prefix + "/"):
            return True
    return False


def matches_any_route(norm: str, routes: list[CompiledRoute]) -> bool:
    if any(r.regex.match(norm) for r in routes):
        return True
    # Dynamic dispatcher helpers like `/api/agent/${agent}/${path}` where the final
    # segment is a caller-supplied sub-action: allow only if the prefix matches a mounted subtree.
    if norm.endswith("/__PARAM__"):
        prefix = norm[: -len("__PARAM__")]
        for r in routes:
            canon = re.sub(r"\{[^}]+\}", "__PARAM__", r.raw)
            if canon.startswith(prefix) and len(canon) > len(prefix):
                return True
    return False


def scan_web_calls() -> list[tuple[str, str, int, str]]:
    """Return list of (normalized_path, raw_path, line_no, rel_file) from Web TS/TSX."""
    findings: list[tuple[str, str, int, str]] = []
    for file_path in sorted(WEB_SRC.rglob("*")):
        if file_path.suffix not in {".ts", ".tsx"} or file_path.name.endswith(".d.ts"):
            continue
        text = file_path.read_text(encoding="utf-8")
        rel = str(file_path.relative_to(REPO_ROOT))
        for idx, line in enumerate(text.splitlines(), start=1):
            stripped = line.strip()
            if stripped.startswith("//") or stripped.startswith("*"):
                continue
            if ".startsWith(" in line or ".includes(" in line:
                continue
            for m in TS_API_CALL_RE.finditer(line):
                raw = m.group(2)
                norm = normalize_client_template(raw)
                if norm:
                    findings.append((norm, raw, idx, rel))
    return findings


def scan_android_calls() -> list[tuple[str, str, int, str]]:
    """Return list of (normalized_path, raw_path, line_no, rel_file) from Android Kotlin."""
    findings: list[tuple[str, str, int, str]] = []
    for sub in ("kotlin", "java"):
        root = ANDROID_ROOT / sub
        if not root.exists():
            continue
        for file_path in sorted(root.rglob("*.kt")):
            text = file_path.read_text(encoding="utf-8")
            rel = str(file_path.relative_to(REPO_ROOT))
            in_block_comment = False
            for idx, line in enumerate(text.splitlines(), start=1):
                stripped = line.strip()
                if stripped.startswith("/*"):
                    in_block_comment = True
                if in_block_comment:
                    if "*/" in stripped:
                        in_block_comment = False
                    continue
                if stripped.startswith("//") or stripped.startswith("*"):
                    continue
                if "startsWith(" in line or "contains(" in line or "Log." in line:
                    continue
                for m in KT_API_RE.finditer(line):
                    raw = m.group(1)
                    # Ignore Hub API paths (`/api/v1/...`) which target `astmora-hub`, not `astmora-server`
                    if raw.startswith("/api/v1/"):
                        continue
                    norm = normalize_client_template(raw)
                    if norm:
                        findings.append((norm, raw, idx, rel))
    return findings


def main() -> int:
    routes = collect_server_routes()
    if len(routes) < 100:
        print(
            f"ERROR: expected >=100 server routes, only discovered {len(routes)}",
            file=sys.stderr,
        )
        return 2

    web_calls = scan_web_calls()
    android_calls = scan_android_calls()
    all_calls = web_calls + android_calls

    mismatches: list[tuple[str, str, int, str]] = []
    for norm, raw, line_no, rel in all_calls:
        if is_ignored_path(norm):
            continue
        if matches_any_route(norm, routes):
            continue
        mismatches.append((norm, raw, line_no, rel))

    print(
        f"API Contract Check: {len(routes)} server routes, "
        f"{len(web_calls)} Web calls, {len(android_calls)} Android calls checked."
    )
    if mismatches:
        print(
            f"\nFAILED: {len(mismatches)} client API call(s) do not match any mounted server route:",
            file=sys.stderr,
        )
        for norm, raw, line_no, rel in mismatches:
            print(f"  - {rel}:{line_no}: {raw}  (normalized: {norm})", file=sys.stderr)
        return 1

    print("OK: All Web and Android API calls match mounted server routes.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
