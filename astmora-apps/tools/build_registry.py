#!/usr/bin/env python3
"""Astmora Independent App Store Builder & Zero-Trust Sanitization Gate.

Validates every standalone workbench app under `apps/<id>/APP.yaml`:
1. Strict sanitization scan (no user home paths, RFC1918/Tailscale IPs, secrets, symlinks).
2. Canonical tree_sha256 computation matching `astmora-core/src/capability/trust.rs` bit-for-bit.
3. Emits `schema_version: 1` App Store `registry.json` with top-level `apps` map.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

try:
    import yaml
except ImportError:
    print("error: PyYAML is required (pip install pyyaml)", file=sys.stderr)
    sys.exit(2)


SANITIZE_PATTERNS = [
    ("unix_home_path", re.compile(r"/(?:home|Users)/[A-Za-z0-9._-]+/")),
    ("windows_home_path", re.compile(r"[A-Za-z]:\\Users\\[A-Za-z0-9._-]+\\")),
    ("rfc1918_10_ip", re.compile(r"\b10\.\d{1,3}\.\d{1,3}\.\d{1,3}\b")),
    ("rfc1918_192_ip", re.compile(r"\b192\.168\.\d{1,3}\.\d{1,3}\b")),
    ("tailscale_cgnat_ip", re.compile(r"\b100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d{1,3}\.\d{1,3}\b")),
    ("openai_like_secret", re.compile(r"\bsk-[A-Za-z0-9_-]{20,}\b")),
    ("github_token", re.compile(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b")),
    ("private_key_block", re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----")),
]

IGNORED_NAMES = {
    ".git",
    "__pycache__",
    ".DS_Store",
    ".pytest_cache",
    ".market-meta.json",
    ".app-store-meta.json",
    "node_modules",
}

BUILD_MANIFEST_IGNORED_NAMES = IGNORED_NAMES | {
    "dist",
    ".studio-data",
    "tsconfig.tsbuildinfo",
    ".build-manifest.json",
}

APP_ID_RE = re.compile(r"^[a-z0-9][a-z0-9_-]{1,62}$")


def compute_tree_sha256(root: Path, ignored_names: set[str] | None = None) -> str:
    skip = ignored_names if ignored_names is not None else IGNORED_NAMES
    files: list[tuple[str, Path]] = []
    for p in root.rglob("*"):
        if any(part in skip for part in p.relative_to(root).parts):
            continue
        if p.is_symlink():
            raise ValueError(f"symlink forbidden in publishable app: {p}")
        if p.is_file():
            rel = p.relative_to(root).as_posix()
            files.append((rel, p))
    files.sort(key=lambda item: item[0].encode("utf-8"))
    outer = hashlib.sha256()
    for rel, path in files:
        file_hex = hashlib.sha256(path.read_bytes()).hexdigest()
        outer.update(f"{rel}\0{file_hex}\n".encode("utf-8"))
    return "sha256:" + outer.hexdigest()


def verify_source_build_integrity(repo_root: Path, app_id: str, app_dir: Path, expected_version: str) -> list[str]:
    """Ensure generated app artifacts match their SSOT under `src/<app_id>` (blocks hand-edited bundles)."""
    issues: list[str] = []
    src_dir = repo_root / "src" / app_id
    manifest_path = app_dir / ".build-manifest.json"
    if not src_dir.is_dir() and not manifest_path.is_file():
        return issues
    if src_dir.is_dir() and not manifest_path.is_file():
        return [f"source tree `src/{app_id}` exists but `.build-manifest.json` is missing; run its build.mjs"]
    try:
        bm = json.loads(manifest_path.read_text(encoding="utf-8"))
    except Exception as exc:
        return [f"invalid `.build-manifest.json`: {exc}"]
    if str(bm.get("version") or "").strip() != expected_version:
        issues.append(
            f"build manifest version '{bm.get('version')}' != APP.yaml version '{expected_version}' (rebuild from src/{app_id})"
        )
    server_mjs = app_dir / "scripts" / "server.mjs"
    if bm.get("server_mjs_sha256"):
        if not server_mjs.is_file():
            issues.append("missing `scripts/server.mjs` declared in .build-manifest.json")
        else:
            actual_srv = "sha256:" + hashlib.sha256(server_mjs.read_bytes()).hexdigest()
            if actual_srv != bm["server_mjs_sha256"]:
                issues.append(
                    "hand-edited `scripts/server.mjs` detected (sha256 mismatch vs .build-manifest.json); "
                    f"edit `src/{app_id}` and re-run build.mjs instead"
                )
    ui_dir = app_dir / "ui"
    if bm.get("ui_tree_sha256"):
        if not ui_dir.is_dir():
            issues.append("missing `ui/` directory declared in .build-manifest.json")
        else:
            actual_ui = compute_tree_sha256(ui_dir, BUILD_MANIFEST_IGNORED_NAMES)
            if actual_ui != bm["ui_tree_sha256"]:
                issues.append(
                    "hand-edited or stale `ui/` detected (tree sha256 mismatch vs .build-manifest.json); "
                    f"rebuild from `src/{app_id}` instead of copying dist manually"
                )
    if src_dir.is_dir() and bm.get("source_tree_sha256"):
        actual_src = compute_tree_sha256(src_dir, BUILD_MANIFEST_IGNORED_NAMES)
        if actual_src != bm["source_tree_sha256"]:
            issues.append(
                f"unbuilt changes in `src/{app_id}` detected (source sha256 mismatch vs .build-manifest.json); "
                f"re-run `node src/{app_id}/server/build.mjs --with-web`"
            )
    return issues


def sanitize_directory(asset_dir: Path) -> list[str]:
    issues: list[str] = []
    for p in asset_dir.rglob("*"):
        rel = p.relative_to(asset_dir).as_posix()
        if any(part in IGNORED_NAMES for part in p.relative_to(asset_dir).parts):
            continue
        if p.is_symlink():
            issues.append(f"{rel}: symlink is forbidden")
            continue
        if ".data/" in rel or rel.endswith("memory.md") or rel.endswith("agent.json"):
            issues.append(f"{rel}: forbidden private runtime artifact")
            continue
        if not p.is_file():
            continue
        try:
            content = p.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        for rule_name, pattern in SANITIZE_PATTERNS:
            for match in pattern.finditer(content):
                snippet = match.group(0)
                if "example" in snippet.lower() or "placeholder" in snippet.lower():
                    continue
                # Standard RFC 1918 CIDR base blocks (e.g. `10.0.0.0/8`, `192.168.0.0/16`) used in
                # firewall/iptables LAN bypass rules are not personal host IPs.
                tail = content[match.end() : match.end() + 4]
                if (snippet == "10.0.0.0" and tail.startswith("/8")) or (
                    snippet == "192.168.0.0" and tail.startswith("/16")
                ):
                    continue
                issues.append(f"{rel}: sanitize rule '{rule_name}' matched '{snippet[:32]}'")
    return issues


def current_git_commit(repo_root: Path) -> str:
    res = subprocess.run(
        ["git", "-C", str(repo_root), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
    )
    return res.stdout.strip() if res.returncode == 0 else ""


def load_existing_versions(repo_root: Path, section: str) -> dict[str, dict[str, dict]]:
    reg_path = repo_root / "registry.json"
    if not reg_path.is_file():
        return {}
    try:
        data = json.loads(reg_path.read_text(encoding="utf-8"))
    except Exception:
        return {}
    items = data.get(section)
    if not isinstance(items, dict):
        return {}
    out: dict[str, dict[str, dict]] = {}
    for item_id, entry in items.items():
        if isinstance(entry, dict) and isinstance(entry.get("versions"), dict):
            out[str(item_id)] = {
                str(ver): dict(meta)
                for ver, meta in entry["versions"].items()
                if isinstance(meta, dict)
            }
    return out


def build_registry(repo_root: Path, store_name: str, repo_url: str) -> dict:
    apps_root = repo_root / "apps"
    all_issues: list[str] = []
    apps_entry: dict[str, dict] = {}
    prev_app_versions = load_existing_versions(repo_root, "apps")

    if apps_root.is_dir():
        for app_dir in sorted(p for p in apps_root.iterdir() if p.is_dir()):
            manifest_path = app_dir / "APP.yaml"
            if not manifest_path.is_file():
                continue
            manifest = yaml.safe_load(manifest_path.read_text(encoding="utf-8")) or {}
            app_id = str(manifest.get("id") or app_dir.name).strip()
            if not APP_ID_RE.match(app_id):
                all_issues.append(f"[app:{app_dir.name}] invalid app id '{app_id}'")
                continue
            version = str(manifest.get("version") or "1.0.0").strip()

            issues = sanitize_directory(app_dir)
            issues.extend(verify_source_build_integrity(repo_root, app_id, app_dir, version))
            if issues:
                all_issues.extend(f"[app:{app_id}] {i}" for i in issues)

            ui_block = manifest.get("ui") or manifest.get("nav_entry") or {}
            runtime_block = manifest.get("runtime") or {}
            agent_block = manifest.get("agent") or {}
            contributes_block = manifest.get("contributes") or {}

            ui_module = str(ui_block.get("ui_module") or "").strip()
            html_entry = str(ui_block.get("html_entry") or "").strip()
            ui_url = str(ui_block.get("url") or "").strip()
            runtime_ui_path = str(runtime_block.get("ui_path") or "").strip()

            if html_entry:
                all_issues.append(
                    f"[app:{app_id}] forbidden legacy `ui.html_entry` ('{html_entry}'): "
                    "only `native` (`ui.ui_module`) and `service` (`ui.url` / `runtime.ui_path`) apps are allowed"
                )
            for panel in (contributes_block.get("workbench_panels") or []):
                if isinstance(panel, dict) and str(panel.get("html_entry") or "").strip():
                    all_issues.append(
                        f"[app:{app_id}] forbidden legacy `html_entry` in workbench_panels[{panel.get('id')}]: "
                        "use `ui_module` (native) or `url` (service)"
                    )

            if ui_module and ui_url:
                all_issues.append(
                    f"[app:{app_id}] ambiguous app_type: cannot set both `ui.ui_module` (native) and `ui.url` (service)"
                )
            elif ui_module:
                app_type = "native"
                mod_rel = ui_module if ui_module.startswith("ui/") else f"ui/{ui_module}"
                if not (app_dir / mod_rel).is_file():
                    all_issues.append(f"[app:{app_id}] declared native `ui.ui_module` not found: {mod_rel}")
            elif ui_url or runtime_ui_path:
                app_type = "service"
            else:
                app_type = "service"
                all_issues.append(
                    f"[app:{app_id}] APP.yaml must declare either `ui.ui_module` (native app) "
                    "or `ui.url` / `runtime.ui_path` (service app)"
                )

            tree_sha = compute_tree_sha256(app_dir)
            has_native_ui = app_type == "native"
            has_agent_bridge = bool(
                agent_block
                or (app_dir / "SKILL.md").is_file()
                or runtime_block.get("mcp_path")
                or manifest.get("mcp_servers")
            )
            icon = str(manifest.get("icon") or ui_block.get("icon") or "").strip()
            accent_color = str(ui_block.get("accent_color") or "").strip()
            icon_file = ""
            for rel_icon in ("ui/icon.svg", "icon.svg", "ui/icon.png", "icon.png", "ui/icon.webp"):
                if (app_dir / rel_icon).is_file():
                    icon_file = rel_icon
                    break
            category = str(manifest.get("category") or "engineering").strip()
            tags = [str(t).strip() for t in (manifest.get("tags") or []) if str(t).strip()]
            config_schema = list(manifest.get("config_schema") or [])
            runtime_kind = str(runtime_block.get("kind") or "").strip()

            versions_map = dict(prev_app_versions.get(app_id) or {})
            versions_map[version] = {
                "git_tag": f"apps/{app_id}/v{version}",
                "path": f"apps/{app_id}",
                "tree_sha256": tree_sha,
                "min_core_version": str(
                    (manifest.get("compatibility") or {}).get("min_core_version") or "0.1.0"
                ),
            }

            entry: dict = {
                "name": str(manifest.get("name") or app_id),
                "latest": version,
                "app_type": app_type,
                "category": category,
                "tags": tags,
                "description": str(manifest.get("description") or "").strip(),
                "license": str(manifest.get("license") or "Apache-2.0"),
                "has_native_ui": has_native_ui,
                "has_agent_bridge": has_agent_bridge,
                "has_config_schema": bool(config_schema),
                "runtime_kind": runtime_kind,
                "versions": versions_map,
            }
            if icon:
                entry["icon"] = icon
            if icon_file:
                entry["icon_file"] = icon_file
            if accent_color:
                entry["accent_color"] = accent_color
            apps_entry[app_id] = entry

    if all_issues:
        print("APP STORE VALIDATION FAILED:", file=sys.stderr)
        for item in all_issues:
            print(f"  - {item}", file=sys.stderr)
        sys.exit(1)

    return {
        "schema_version": 1,
        "store_name": store_name,
        "repo_name": "astmora-apps",
        "repo_url": repo_url,
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "git_commit": current_git_commit(repo_root),
        "apps": apps_entry,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Validate astmora-apps and build App Store registry.json")
    ap.add_argument("--repo-root", default=str(Path(__file__).resolve().parent.parent))
    ap.add_argument("--store-name", default="Astmora 官方应用商店")
    ap.add_argument("--repo-url", default="https://github.com/astmora/astmora-apps")
    ap.add_argument("--check", action="store_true", help="Verify only, do not write registry.json")
    args = ap.parse_args()

    repo_root = Path(args.repo_root).resolve()
    registry = build_registry(repo_root, args.store_name, args.repo_url)
    if not args.check:
        out_path = repo_root / "registry.json"
        out_path.write_text(json.dumps(registry, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(f"OK: wrote {out_path} ({len(registry['apps'])} apps)")
    else:
        print(f"OK: verified {len(registry['apps'])} apps")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
