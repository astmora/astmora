#!/usr/bin/env python3
"""Cross-client HTTP API contract verifier for Astmora.

1. Server surface (`astmora-app/server`):
   Extracts all mounted Axum routes from `astmora-app/server/src` and verifies
   that every `/api/...` path referenced by the Web UI (`clients/app/src`) and
   Android client (`clients/app/android/app/src/main/kotlin`) resolves to a valid
   mounted server route.
2. Hub surface (`astmora-hub`):
   Extracts all mounted `/api/v1/...` routes from `astmora-hub/src/http.rs` and
   verifies that every `/api/v1/...` path called by the Hub Admin Console
   (`astmora-hub/web/src`) and the Mesh Hub SDK (`astmora-mesh/src/hub_client.rs`)
   resolves to a valid mounted Hub route.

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
HUB_HTTP_RS = REPO_ROOT / "astmora-hub" / "src" / "http.rs"
HUB_WEB_SRC = REPO_ROOT / "astmora-hub" / "web" / "src"
MESH_HUB_CLIENT_RS = REPO_ROOT / "astmora-mesh" / "src" / "hub_client.rs"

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
HUB_WEB_API_RE = re.compile(r"""(['"`])(/api/v1/[^'"`\n]+)\1""")
RUST_HUB_API_RE = re.compile(r'"(/api/v1/[^"\n]+)"')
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


def collect_routes_from_sources(sources: list[tuple[pathlib.Path, str]]) -> list[CompiledRoute]:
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


def collect_server_routes() -> list[CompiledRoute]:
    return collect_routes_from_sources(
        [
            (SERVER_SRC / "http" / "mod.rs", ""),
            (SERVER_SRC / "http" / "routes.rs", ""),
            (SERVER_SRC / "http" / "routes_ext.rs", ""),
            (SERVER_SRC / "tasks" / "http.rs", "/api/tasks"),
            (SERVER_SRC / "library" / "router.rs", "/api/library"),
            (SERVER_SRC / "apps" / "router.rs", "/api/apps"),
            (SERVER_SRC / "http" / "workbench_apps.rs", "/api/apps"),
            (SERVER_SRC / "web_access.rs", ""),
        ]
    )


def collect_hub_routes() -> list[CompiledRoute]:
    return collect_routes_from_sources([(HUB_HTTP_RS, "")])


def normalize_client_template(raw: str) -> str | None:
    """Turn a TS/Kotlin/Rust interpolated URL template into a probe path for matching."""
    path = raw.split("?", 1)[0].split("#", 1)[0].strip()
    if not path.startswith("/api/"):
        return None
    if path.endswith("/") and "${" not in path and "$" not in path and "{" not in path:
        return None
    # Strip trailing query/suffix/action interpolations directly glued onto a segment
    path = re.sub(
        r"\$\{(?:qs|query|suffix|params|search|action|subpath|tail|rest|ext)(?:\b[^}]*)?\}?$",
        "",
        path,
    )
    path = re.sub(r"\$(?:qs|query|suffix|params|queryString)\b.*$", "", path)
    # Strip unclosed ternary query string tail left after splitting at `?`
    path = re.sub(r"\$\{[^}]*$", "", path)
    # Replace TS/Kotlin `${...}`, Rust `{...}`, or Kotlin `$ident` path parameters
    path = re.sub(r"\$\{[^}]+\}", "__PARAM__", path)
    path = re.sub(r"\{[^}]+\}", "__PARAM__", path)
    path = re.sub(r"\$[A-Za-z_][A-Za-z0-9_]*", "__PARAM__", path)
    path = path.rstrip(".,;:)`]'\"").rstrip("/")
    path = re.sub(r"/+", "/", path)
    if path in {"/api", "/api/v1"}:
        return None
    return path


def is_ignored_server_path(path: str) -> bool:
    for prefix in EXPLICIT_NON_SERVER_PREFIXES:
        if path == prefix or path.startswith(prefix + "/"):
            return True
    return False


def matches_any_route(norm: str, routes: list[CompiledRoute]) -> bool:
    if any(r.regex.match(norm) for r in routes):
        return True
    if norm.endswith("/__PARAM__"):
        prefix = norm[: -len("__PARAM__")]
        for r in routes:
            canon = re.sub(r"\{[^}]+\}", "__PARAM__", r.raw)
            if canon.startswith(prefix) and len(canon) > len(prefix):
                return True
    return False


def scan_web_calls() -> list[tuple[str, str, int, str]]:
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
                    if raw.startswith("/api/v1/"):
                        continue
                    norm = normalize_client_template(raw)
                    if norm:
                        findings.append((norm, raw, idx, rel))
    return findings


def scan_hub_web_calls() -> list[tuple[str, str, int, str]]:
    findings: list[tuple[str, str, int, str]] = []
    if not HUB_WEB_SRC.exists():
        return findings
    for file_path in sorted(HUB_WEB_SRC.rglob("*")):
        if file_path.suffix not in {".ts", ".tsx"} or file_path.name.endswith(".d.ts"):
            continue
        text = file_path.read_text(encoding="utf-8")
        rel = str(file_path.relative_to(REPO_ROOT))
        for idx, line in enumerate(text.splitlines(), start=1):
            stripped = line.strip()
            if stripped.startswith("//") or stripped.startswith("*"):
                continue
            for m in HUB_WEB_API_RE.finditer(line):
                raw = m.group(2)
                norm = normalize_client_template(raw)
                if norm:
                    findings.append((norm, raw, idx, rel))
    return findings


def scan_mesh_hub_client_calls() -> list[tuple[str, str, int, str]]:
    findings: list[tuple[str, str, int, str]] = []
    if not MESH_HUB_CLIENT_RS.exists():
        return findings
    text = MESH_HUB_CLIENT_RS.read_text(encoding="utf-8")
    cfg_test = text.find("#[cfg(test)]")
    if cfg_test != -1:
        text = text[:cfg_test]
    rel = str(MESH_HUB_CLIENT_RS.relative_to(REPO_ROOT))
    for idx, line in enumerate(text.splitlines(), start=1):
        stripped = line.strip()
        if stripped.startswith("//"):
            continue
        for m in RUST_HUB_API_RE.finditer(line):
            raw = m.group(1)
            norm = normalize_client_template(raw)
            if norm:
                findings.append((norm, raw, idx, rel))
    return findings


def main() -> int:
    server_routes = collect_server_routes()
    hub_routes = collect_hub_routes()
    if len(server_routes) < 100 or len(hub_routes) < 30:
        print(
            f"ERROR: unexpected route discovery count (server={len(server_routes)}, hub={len(hub_routes)})",
            file=sys.stderr,
        )
        return 2

    web_calls = scan_web_calls()
    android_calls = scan_android_calls()
    hub_web_calls = scan_hub_web_calls()
    mesh_hub_calls = scan_mesh_hub_client_calls()

    mismatches: list[tuple[str, str, str, int, str]] = []
    for norm, raw, line_no, rel in web_calls + android_calls:
        if is_ignored_server_path(norm):
            continue
        if not matches_any_route(norm, server_routes):
            mismatches.append(("server", norm, raw, line_no, rel))

    for norm, raw, line_no, rel in hub_web_calls + mesh_hub_calls:
        if not matches_any_route(norm, hub_routes):
            mismatches.append(("hub", norm, raw, line_no, rel))

    print(
        f"API Contract Check:\n"
        f"  - Server: {len(server_routes)} routes, {len(web_calls)} Web calls, {len(android_calls)} Android calls\n"
        f"  - Hub:    {len(hub_routes)} routes, {len(hub_web_calls)} Hub Web calls, {len(mesh_hub_calls)} Mesh SDK calls"
    )
    if mismatches:
        print(
            f"\nFAILED: {len(mismatches)} client API call(s) do not match any mounted route:",
            file=sys.stderr,
        )
        for surface, norm, raw, line_no, rel in mismatches:
            print(f"  - [{surface}] {rel}:{line_no}: {raw}  (normalized: {norm})", file=sys.stderr)
        return 1

    print("OK: All Server and Hub cross-client API contracts match mounted routes.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
