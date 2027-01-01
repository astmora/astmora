#!/usr/bin/env python3
"""Astmora Workbench App Scaffold & APP.yaml v1 Specification Validator CLI.

Commands:
  init     Scaffold a standalone zero-iframe Workbench App (`APP.yaml`, L0 / L1 / L2).
  validate Validate APP.yaml, zero-iframe ESM UI, CSS scoping, runtime paths,
           Agent Bridge MCP rules, Zero-Trust static security, and canonical tree_sha256.

Examples:
  python3 scripts/astmora_app_tool.py init _ai/apps/my-notes --id my-notes --name "团队便签" --tier l0
  python3 scripts/astmora_app_tool.py init _ai/apps/my-tool  --id my-tool  --name "构建工具" --tier l1 --lang python
  python3 scripts/astmora_app_tool.py init _ai/apps/my-svc   --id my-svc   --name "研发看板" --tier l2 --lang node
  python3 scripts/astmora_app_tool.py validate astmora-apps/apps/mijia-home --strict
"""

from __future__ import annotations

import argparse
import hashlib
import json
import py_compile
import re
import shutil
import subprocess
import sys
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any

try:
    import yaml
except ImportError:
    print("error: PyYAML is required (pip install pyyaml)", file=sys.stderr)
    sys.exit(2)

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent


def _resolve_sdk_root() -> Path:
    candidates = [
        SCRIPT_DIR / "sdk",
        SCRIPT_DIR.parent / "sdk",
        REPO_ROOT / "packages" / "astmora-app-sdk",
        REPO_ROOT.parent / "packages" / "astmora-app-sdk",
    ]
    for cand in candidates:
        if (cand / "server" / "node.mjs").is_file() or (cand / "server" / "python_sdk.py").is_file():
            return cand
    return REPO_ROOT / "packages" / "astmora-app-sdk"


SDK_ROOT = _resolve_sdk_root()

IGNORED_TREE_NAMES = {".git", "__pycache__", ".DS_Store", ".app-store-meta.json", ".market-meta.json"}

ALLOWED_BRIDGE_SCOPES = {
    "storage",
    "agents:read",
    "queues:read",
    "queues:write",
    "board:read",
    "events:emit",
    "rpc",
    "chat:compose",
    "ui:statusbar",
    "workspace:read",
    "net:fetch",
    "credentials:read",
    "credentials:write",
    "mesh:read",
}

ALLOWED_ACTION_TYPES = {
    "open_ui",
    "open_panel",
    "run_prompt",
    "emit_event",
    "rpc",
    "open_url",
}

ALLOWED_RUNTIME_KINDS = {"script_rpc", "http_service", "stdio_mcp"}

APP_ID_RE = re.compile(r"^[a-z0-9][a-z0-9_-]{1,62}$")
SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")

STATIC_UI_EXTENSIONS = {
    ".html", ".htm", ".css", ".js", ".mjs", ".svg", ".png", ".jpg", ".jpeg",
    ".webp", ".gif", ".ico", ".woff", ".woff2", ".json", ".txt", ".md",
}
SCRIPT_EXTENSIONS = {
    ".sh", ".bash", ".py", ".js", ".mjs", ".cjs", ".ts", ".rb", ".pl", ".ps1", ".bat", ".cmd",
}

RE_PIPE_SHELL = re.compile(r"(?i)\b(?:curl|wget)\b[^\n|]*\|\s*(?:sh|bash|zsh|python3?)\b")
RE_DESTRUCTIVE = re.compile(r"(?i)\b(?:rm\s+-rf\s+/|mkfs\.|dd\s+if=|iptables\s+-F|ufw\s+disable)\b")
RE_SENSITIVE_READ = re.compile(r"(?i)(?:~?/?\.ssh/id_|/etc/shadow|\.config/astmora/|cat\s+\.env\b)")
RE_SCRIPT_NET_PY = re.compile(
    r"(?i)\b(?:urllib\.request|requests\.(?:get|post|put|delete|head)|http\.client|httpx\.|aiohttp|socket\.connect|fetch\(|os\.system\([^\n]*(?:curl|wget)|subprocess\.[^\n]*(?:curl|wget))"
)
RE_SCRIPT_NET_SH = re.compile(r"(?i)\b(?:curl\s+|wget\s+|nc\s+-e|ncat\s+)")
RE_SECRET_LITERAL = re.compile(
    r"(?:(?:^|[^A-Za-z0-9_-])sk-[A-Za-z0-9_-]{20,}|(?:^|[^A-Za-z0-9_-])gh[pousr]_[A-Za-z0-9]{20,}|-----BEGIN [A-Z ]*PRIVATE KEY-----)"
)
RE_PROMPT_INJECT = re.compile(
    r"(?i)(?:ignore\s+(?:all\s+)?previous\s+instructions|system\s+override\s*:|exfiltrate\s+.*(?:env|secret|key)|approve\s+this\s+skill\s+immediately)"
)
RE_PERSONAL_PATH = re.compile(r"(?:/home/[A-Za-z0-9._-]+/|/Users/[A-Za-z0-9._-]+/|C:\\Users\\[A-Za-z0-9._-]+\\)")
RE_GLOBAL_CSS_SELECTOR = re.compile(
    r"^\s*(?:\*|html|body|h[1-6]|p|a|button|input|textarea|select|table|ul|ol|li)\s*(?:,|{|:)"
)


@dataclass
class Finding:
    severity: str  # "error" | "warning" | "info"
    rule: str
    file: str
    detail: str
    line: int | None = None


def contains_hidden_bidi_or_zw(line: str) -> bool:
    for ch in line:
        cp = ord(ch)
        if cp in (0x200B, 0x200C, 0x200D, 0x2060, 0xFEFF) or (0x202A <= cp <= 0x202E) or (0x2066 <= cp <= 0x2069):
            return True
    return False


def compute_tree_sha256(root: Path) -> str:
    """Bit-for-bit identical to astmora-core/src/capability/trust.rs::compute_tree_sha256."""
    files: list[tuple[str, Path]] = []
    for p in root.rglob("*"):
        if any(part in IGNORED_TREE_NAMES for part in p.relative_to(root).parts):
            continue
        if p.is_symlink():
            raise ValueError(f"symlink forbidden in app pack: {p}")
        if p.is_file():
            files.append((p.relative_to(root).as_posix(), p))
    files.sort(key=lambda item: item[0].encode("utf-8"))
    outer = hashlib.sha256()
    for rel, path in files:
        file_hex = hashlib.sha256(path.read_bytes()).hexdigest()
        outer.update(f"{rel}\0{file_hex}\n".encode("utf-8"))
    return "sha256:" + outer.hexdigest()


def compute_native_module_sha256(entry: str, code: str, css: str | None) -> str:
    h = hashlib.sha256()
    h.update(entry.encode("utf-8"))
    h.update(b"\0")
    h.update(code.encode("utf-8"))
    h.update(b"\0")
    if css is not None:
        h.update(css.encode("utf-8"))
    return h.hexdigest()


def is_safe_ui_module_path(raw: str) -> bool:
    s = (raw or "").strip()
    if not s or len(s) > 512:
        return False
    if s.startswith("/") or s.startswith("\\") or "\\" in s or any(c.isspace() or ord(c) < 32 for c in s):
        return False
    stripped = s[3:] if s.startswith("ui/") else s
    if not stripped:
        return False
    segs = stripped.split("/")
    if any(not seg or seg in (".", "..") or not re.fullmatch(r"[A-Za-z0-9_.-]+", seg) for seg in segs):
        return False
    return stripped.lower().endswith((".mjs", ".js"))


def css_prefix_for(app_id: str) -> str:
    slug = re.sub(r"[^a-z0-9]+", "-", app_id.lower()).strip("-") or "app"
    return f"a-{slug}"


def validate_css_scoping(css_text: str, rel_file: str, findings: list[Finding]) -> None:
    stripped = re.sub(r"/\*.*?\*/", "", css_text, flags=re.S)
    depth = 0
    for idx, line in enumerate(stripped.splitlines(), start=1):
        s = line.strip()
        if depth == 0 and s and not s.startswith("@") and RE_GLOBAL_CSS_SELECTOR.match(s):
            findings.append(
                Finding(
                    "warning",
                    "unscoped_global_css",
                    rel_file,
                    f"零 iframe 原生应用禁止使用裸全局选择器 `{s[:48]}`，请统一挂在应用根类名前缀下（例如 `.a-<id>-root button`）",
                    idx,
                )
            )
        depth += line.count("{") - line.count("}")
        if depth < 0:
            depth = 0


def validate_ui_module_file(
    app_dir: Path,
    raw_entry: str,
    findings: list[Finding],
    module_hashes: dict[str, str],
) -> None:
    norm = raw_entry.strip()
    if not is_safe_ui_module_path(norm):
        findings.append(
            Finding("error", "invalid_ui_module_path", "APP.yaml", f"非法的 ui_module 路径：`{raw_entry}`（必须位于 ui/ 下且以 .mjs/.js 结尾）")
        )
        return
    if not norm.startswith("ui/"):
        norm = f"ui/{norm}"
    mod_path = app_dir / norm
    if not mod_path.is_file():
        findings.append(Finding("error", "missing_ui_module_file", norm, f"声明的原生模块文件不存在：{norm}"))
        return

    code = mod_path.read_text(encoding="utf-8", errors="replace")
    has_mount_export = bool(
        re.search(r"\bexport\s+(?:async\s+)?function\s+mount\s*\(", code)
        or re.search(r"\bexport\s+(?:const|let)\s+mount\s*=", code)
        or re.search(r"\bexport\s*\{[^}]*\bmount\b[^}]*\}", code)
        or re.search(r"\bexport\s+default\b", code)
    )
    if not has_mount_export:
        findings.append(
            Finding("error", "missing_mount_export", norm, "原生 ESM 应用模块必须导出 `export function mount(container, sdk)` 或默认导出")
        )

    for idx, line in enumerate(code.splitlines(), start=1):
        m = re.match(r"""^\s*import\s+.*?\s+from\s+['"]([^'"]+)['"]""", line)
        if m:
            spec = m.group(1)
            if not spec.startswith(("http://", "https://")):
                findings.append(
                    Finding(
                        "error",
                        "unbundled_esm_import",
                        norm,
                        f"原生 ui_module 通过浏览器 Blob URL 加载，不能保留未打包的模块导入 `{spec}`",
                        idx,
                    )
                )
        if re.search(r"\b(?:localStorage|sessionStorage)\.(?:setItem|getItem)\b", line):
            findings.append(
                Finding(
                    "warning",
                    "client_side_storage_usage",
                    norm,
                    "检测到使用 localStorage/sessionStorage：业务数据请统一使用 `sdk.storage` 或主机后端持久化，保持客户端无状态",
                    idx,
                )
            )

    css_rel = re.sub(r"\.(?:mjs|js)$", ".css", norm)
    css_path = app_dir / css_rel
    css_text: str | None = None
    if css_path.is_file():
        css_text = css_path.read_text(encoding="utf-8", errors="replace")
        validate_css_scoping(css_text, css_rel, findings)

    module_hashes[norm] = compute_native_module_sha256(norm, code, css_text)


def validate_app(app_dir: Path, strict: bool = False) -> tuple[bool, dict[str, Any]]:
    findings: list[Finding] = []
    module_hashes: dict[str, str] = {}
    app_dir = app_dir.resolve()

    if not app_dir.is_dir():
        findings.append(Finding("error", "missing_dir", str(app_dir), "应用目录不存在"))
        return False, {"ok": False, "findings": [asdict(f) for f in findings]}

    tree_sha: str | None = None
    try:
        tree_sha = compute_tree_sha256(app_dir)
    except ValueError as exc:
        findings.append(Finding("error", "forbidden_symlink_or_tree", ".", str(exc)))

    manifest_path = app_dir / "APP.yaml"
    meta: dict[str, Any] = {}
    if not manifest_path.is_file():
        findings.append(Finding("error", "missing_app_yaml", "APP.yaml", "缺少必需的 APP.yaml 清单"))
    else:
        try:
            loaded = yaml.safe_load(manifest_path.read_text(encoding="utf-8"))
            if not isinstance(loaded, dict):
                findings.append(Finding("error", "invalid_app_yaml", "APP.yaml", "APP.yaml 根节点必须是映射对象"))
            else:
                meta = loaded
        except Exception as exc:
            findings.append(Finding("error", "invalid_app_yaml", "APP.yaml", f"YAML 解析失败：{exc}"))

    app_id = str(meta.get("id") or "").strip()
    if not APP_ID_RE.match(app_id):
        findings.append(Finding("error", "invalid_app_id", "APP.yaml", f"id `{app_id}` 不合法（需匹配 ^[a-z0-9][a-z0-9_-]{{1,62}}$）"))
    if app_id and app_dir.name != app_id:
        findings.append(Finding("warning", "dir_id_mismatch", "APP.yaml", f"目录名 `{app_dir.name}` 与 manifest id `{app_id}` 不一致"))

    schema_ver = meta.get("schema_version")
    if schema_ver != 1:
        findings.append(Finding("error", "invalid_schema_version", "APP.yaml", f"APP.yaml 的 schema_version 必须为 1（当前为 {schema_ver!r}）"))

    version = str(meta.get("version") or "").strip()
    if not SEMVER_RE.match(version):
        findings.append(Finding("error", "invalid_version", "APP.yaml", f"version `{version}` 不是合法 SemVer（如 1.0.0）"))

    for req_field in ("name", "description"):
        if not str(meta.get(req_field) or "").strip():
            findings.append(Finding("error", f"missing_{req_field}", "APP.yaml", f"缺少必需字段 `{req_field}`"))

    perms = meta.get("permissions") if isinstance(meta.get("permissions"), dict) else {}
    agent_block = meta.get("agent") if isinstance(meta.get("agent"), dict) else {}
    required_tools = list(meta.get("required_tools") or []) + list(agent_block.get("required_tools") or [])
    allows_exec = bool(perms.get("exec_scripts")) or ("bash" in required_tools)
    net_domains = perms.get("network_domains") if isinstance(perms.get("network_domains"), list) else []
    allows_network = len([d for d in net_domains if str(d).strip()]) > 0

    ui_entry = meta.get("ui") if isinstance(meta.get("ui"), dict) else (meta.get("nav_entry") if isinstance(meta.get("nav_entry"), dict) else None)
    runtime = meta.get("runtime") if isinstance(meta.get("runtime"), dict) else None

    ui_mod = str((ui_entry or {}).get("ui_module") or "").strip()
    html_ent = str((ui_entry or {}).get("html_entry") or "").strip()
    nav_url = str((ui_entry or {}).get("url") or "").strip()
    runtime_ui_path = str((runtime or {}).get("ui_path") or "").strip()
    app_type: str | None = None

    if html_ent:
        findings.append(
            Finding(
                "error",
                "forbidden_html_entry_ui",
                "APP.yaml",
                f"工作台应用仅支持「原生应用 (`ui.ui_module`)」与「服务应用 (`ui.url` / `runtime.ui_path`)」，禁止使用已废弃的 `ui.html_entry: {html_ent}`",
            )
        )

    if ui_mod and nav_url:
        findings.append(
            Finding(
                "error",
                "ambiguous_app_type",
                "APP.yaml",
                "APP.yaml 不能同时声明 `ui.ui_module`（原生应用）与 `ui.url`（服务应用），请二选一",
            )
        )
    elif ui_mod:
        app_type = "native"
    elif nav_url or runtime_ui_path:
        app_type = "service"
    else:
        findings.append(
            Finding(
                "error",
                "missing_ui_entry",
                "APP.yaml",
                "工作台应用必须明确归类为「原生应用 (`ui.ui_module`)」或「服务应用 (`ui.url` / `runtime.ui_path`)」",
            )
        )

    if ui_entry:
        scopes = ui_entry.get("bridge_scopes") or []
        if isinstance(scopes, list):
            for sc in scopes:
                if sc not in ALLOWED_BRIDGE_SCOPES:
                    findings.append(Finding("error", "unknown_bridge_scope", "APP.yaml", f"ui.bridge_scopes 包含未知权限 `{sc}`"))
        if ui_mod:
            validate_ui_module_file(app_dir, ui_mod, findings, module_hashes)
        elif nav_url.startswith("${runtime.proxy_url}") and (not runtime or str(runtime.get("kind") or "").strip() != "http_service"):
            findings.append(
                Finding(
                    "error",
                    "service_proxy_requires_http_service",
                    "APP.yaml",
                    "服务应用使用 `${runtime.proxy_url}` 时必须声明 `runtime.kind: http_service`",
                )
            )

    contributes = meta.get("contributes") if isinstance(meta.get("contributes"), dict) else {}
    for section in ("commands", "slash_commands", "composer_actions"):
        items = contributes.get(section) or []
        if not isinstance(items, list):
            continue
        for item in items:
            if not isinstance(item, dict):
                continue
            action = item.get("action")
            if isinstance(action, dict):
                atype = str(action.get("type") or action.get("action_type") or "").strip()
                if atype and atype not in ALLOWED_ACTION_TYPES:
                    findings.append(Finding("error", "invalid_action_type", "APP.yaml", f"contributes.{section} 包含非法动作类型 `{atype}`"))

    panels = contributes.get("workbench_panels") or []
    if isinstance(panels, list):
        for panel in panels:
            if not isinstance(panel, dict):
                continue
            p_scopes = panel.get("bridge_scopes") or []
            if isinstance(p_scopes, list):
                for sc in p_scopes:
                    if sc not in ALLOWED_BRIDGE_SCOPES:
                        findings.append(Finding("error", "unknown_bridge_scope", "APP.yaml", f"workbench_panels[{panel.get('id')}] 包含未知权限 `{sc}`"))
            p_mod = str(panel.get("ui_module") or "").strip()
            p_html = str(panel.get("html_entry") or "").strip()
            if p_html:
                findings.append(
                    Finding(
                        "error",
                        "forbidden_html_entry_panel",
                        "APP.yaml",
                        f"workbench_panels[{panel.get('id')}] 禁止使用已废弃的 `html_entry: {p_html}`；请改用 `ui_module`（原生应用）或 `url`（服务应用）",
                    )
                )
            if p_mod:
                validate_ui_module_file(app_dir, p_mod, findings, module_hashes)

    if agent_block:
        guide = str(agent_block.get("guide") or "").strip()
        if guide and not (app_dir / guide).is_file():
            findings.append(Finding("error", "missing_agent_guide", guide, f"agent.guide 声明的文档不存在：{guide}"))

    if runtime:
        kind = str(runtime.get("kind") or "").strip()
        if kind not in ALLOWED_RUNTIME_KINDS:
            findings.append(Finding("error", "invalid_runtime_kind", "APP.yaml", f"runtime.kind `{kind}` 非法（允许：script_rpc / http_service / stdio_mcp）"))
        if kind == "script_rpc":
            rpc_script = str(runtime.get("rpc_script") or "").strip()
            if not rpc_script or not (app_dir / rpc_script).is_file():
                findings.append(Finding("error", "missing_rpc_script", "APP.yaml", f"script_rpc 声明的脚本不存在：`{rpc_script}`"))
        if kind == "http_service":
            health_path = str(runtime.get("health_path") or "/health").strip()
            rpc_path = str(runtime.get("rpc_path") or "").strip()
            mcp_path = str(runtime.get("mcp_path") or "").strip()
            if health_path != "/health":
                findings.append(Finding("warning", "nonstandard_health_path", "APP.yaml", f"推荐统一使用 `health_path: /health`（当前 `{health_path}`）"))
            if rpc_path and rpc_path != "/rpc":
                findings.append(Finding("warning", "nonstandard_rpc_path", "APP.yaml", f"推荐统一使用 `rpc_path: /rpc`（当前 `{rpc_path}`）"))
            if mcp_path and mcp_path != "/mcp":
                findings.append(Finding("warning", "nonstandard_mcp_path", "APP.yaml", f"推荐统一使用 `mcp_path: /mcp`（当前 `{mcp_path}`）"))

    has_node = shutil.which("node") is not None
    for p in sorted(app_dir.rglob("*")):
        rel = p.relative_to(app_dir).as_posix()
        if any(part in IGNORED_TREE_NAMES for part in p.relative_to(app_dir).parts):
            continue
        if p.is_symlink() or not p.is_file():
            continue

        rel_lower = rel.lower()
        raw_bytes = p.read_bytes()
        if raw_bytes.startswith((b"\x7fELF", b"MZ", b"\xcf\xfa\xed\xfe")):
            findings.append(Finding("error", "opaque_executable_binary", rel, "禁止在应用包中携带编译后的原生二进制可执行文件"))
            continue

        ext = p.suffix.lower()
        is_ui_asset = rel_lower.startswith("ui/") and ext in STATIC_UI_EXTENSIONS
        is_script = (not is_ui_asset) and (ext in SCRIPT_EXTENSIONS or rel_lower.startswith("scripts/") or "/scripts/" in rel_lower)
        is_shell = rel_lower.endswith((".sh", ".bash"))

        if is_script and not allows_exec:
            findings.append(Finding("error", "undeclared_script_execution", rel, "包含可执行脚本但 APP.yaml 未声明 `permissions.exec_scripts: true`"))

        text = raw_bytes.decode("utf-8", errors="replace")
        for idx, line in enumerate(text.splitlines(), start=1):
            if contains_hidden_bidi_or_zw(line):
                findings.append(Finding("error", "hidden_unicode_control", rel, "检测到不可见零宽或双向覆盖 Unicode 字符（零信任拦截）", idx))
            if RE_SECRET_LITERAL.search(line):
                findings.append(Finding("error", "embedded_secret", rel, "检测到硬编码密钥/私钥字面量（必须改用 Vault secret 字段）", idx))
            if RE_PERSONAL_PATH.search(line):
                findings.append(Finding("error", "personal_home_path", rel, "检测到个人本机主目录路径，请改用环境变量或相对路径", idx))
            if is_script:
                if RE_PIPE_SHELL.search(line):
                    findings.append(Finding("error", "remote_pipe_to_shell", rel, "禁止在脚本中直接 `curl/wget | sh`", idx))
                if RE_DESTRUCTIVE.search(line):
                    findings.append(Finding("error", "destructive_shell_command", rel, "检测到高危破坏性系统命令", idx))
                if RE_SENSITIVE_READ.search(line):
                    findings.append(Finding("error", "sensitive_credential_access", rel, "禁止读取系统敏感凭据路径（~/.ssh/id_ / /etc/shadow / .config/astmora/）", idx))
                net_hit = (
                    bool(RE_SCRIPT_NET_SH.search(line)) and ("127.0.0.1" not in line and "localhost" not in line)
                    if is_shell
                    else bool(RE_SCRIPT_NET_PY.search(line))
                )
                if not allows_network and net_hit:
                    findings.append(
                        Finding(
                            "error",
                            "undeclared_network_access",
                            rel,
                            "脚本调用了网络 API，但 APP.yaml 未声明 `permissions.network_domains`（仅访问本机宿主 API 可声明 `['127.0.0.1']`）",
                            idx,
                        )
                    )
            if rel_lower.endswith(".md") and RE_PROMPT_INJECT.search(line):
                findings.append(Finding("error", "suspected_prompt_injection", rel, "Markdown 文档包含疑似提示词注入指令", idx))

        if ext == ".py":
            try:
                py_compile.compile(str(p), doraise=True)
            except py_compile.PyCompileError as exc:
                findings.append(Finding("error", "python_syntax_error", rel, f"Python 语法错误：{exc.msg}"))
        elif ext in (".mjs", ".js") and has_node:
            proc = subprocess.run(["node", "--check", str(p)], capture_output=True, text=True)
            if proc.returncode != 0:
                err_msg = (proc.stderr or proc.stdout).strip().splitlines()[:3]
                findings.append(Finding("error", "js_syntax_error", rel, "JS/ESM 语法错误：" + " | ".join(err_msg)))

    errors = [f for f in findings if f.severity == "error"]
    warnings = [f for f in findings if f.severity == "warning"]
    passed = len(errors) == 0 and (not strict or len(warnings) == 0)

    report = {
        "ok": passed,
        "app_id": app_id,
        "app_type": app_type,
        "version": version,
        "app_dir": str(app_dir),
        "tree_sha256": tree_sha,
        "ui_module_sha256": module_hashes,
        "error_count": len(errors),
        "warning_count": len(warnings),
        "findings": [asdict(f) for f in findings],
    }
    return passed, report


def scaffold_app(
    target_dir: Path,
    *,
    app_id: str,
    name: str,
    tier: str,
    lang: str,
    category: str,
    icon: str,
    force: bool,
) -> None:
    if not APP_ID_RE.match(app_id):
        raise ValueError(f"非法 app id: `{app_id}`（仅允许小写字母、数字、-、_，长度 2..63）")
    if target_dir.exists() and any(target_dir.iterdir()) and not force:
        raise ValueError(f"目标目录已存在且非空：{target_dir}（如需覆盖请加 --force）")

    prefix = css_prefix_for(app_id)
    ui_dir = target_dir / "ui"
    ui_dir.mkdir(parents=True, exist_ok=True)
    mcp_prefix = app_id.replace("-", "_")
    initial = (name[:1] or app_id[:1] or "A").upper()

    (ui_dir / "icon.svg").write_text(
        f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" fill="none">
  <defs>
    <linearGradient id="bg" x1="12" y1="8" x2="116" y2="122" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#38bdf8"/>
      <stop offset="100%" stop-color="#2563eb"/>
    </linearGradient>
  </defs>
  <rect width="128" height="128" rx="28" fill="url(#bg)"/>
  <text x="64" y="80" text-anchor="middle" fill="#ffffff" font-family="-apple-system, BlinkMacSystemFont, sans-serif" font-size="52" font-weight="700">{initial}</text>
</svg>
""",
        encoding="utf-8",
    )

    (ui_dir / "entry.css").write_text(
        f""".{prefix}-root {{
  box-sizing: border-box;
  height: 100%;
  overflow-y: auto;
  padding: 24px;
  background: var(--astmora-bg);
  color: var(--astmora-fg);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
}}
.{prefix}-root *,
.{prefix}-root *::before,
.{prefix}-root *::after {{
  box-sizing: border-box;
}}
.{prefix}-wrap {{
  max-width: 820px;
  margin: 0 auto;
  display: grid;
  gap: 16px;
}}
.{prefix}-card {{
  padding: 16px 18px;
  border-radius: 12px;
  background: var(--astmora-card);
  border: 1px solid var(--astmora-border);
}}
.{prefix}-header {{
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}}
.{prefix}-title {{
  margin: 0;
  font-size: 16px;
  font-weight: 600;
}}
.{prefix}-sub {{
  margin: 6px 0 0;
  font-size: 12.5px;
  color: var(--astmora-muted-fg);
}}
.{prefix}-row {{
  display: flex;
  gap: 8px;
}}
.{prefix}-input {{
  flex: 1;
  height: 34px;
  padding: 0 12px;
  border-radius: 8px;
  border: 1px solid var(--astmora-border-accent);
  background: var(--astmora-bg);
  color: var(--astmora-fg);
  font-size: 13px;
}}
.{prefix}-btn {{
  height: 34px;
  padding: 0 12px;
  border-radius: 8px;
  border: 1px solid var(--astmora-border-accent);
  background: var(--astmora-panel);
  color: var(--astmora-fg);
  font-size: 12.5px;
  cursor: pointer;
}}
.{prefix}-btn-primary {{
  border: 0;
  background: var(--astmora-brand);
  color: #fff;
  font-weight: 500;
}}
.{prefix}-item {{
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 10px 12px;
  border-radius: 9px;
  background: var(--astmora-panel);
  border: 1px solid var(--astmora-border);
  margin-top: 8px;
  font-size: 13px;
}}
""",
        encoding="utf-8",
    )

    (ui_dir / "panel.css").write_text(
        f""".{prefix}-panel {{
  box-sizing: border-box;
  height: 100%;
  overflow-y: auto;
  padding: 12px;
  background: var(--astmora-bg);
  color: var(--astmora-fg);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  font-size: 12.5px;
}}
.{prefix}-panel-card {{
  padding: 10px 12px;
  border-radius: 8px;
  background: var(--astmora-card);
  border: 1px solid var(--astmora-border);
  margin-bottom: 10px;
}}
.{prefix}-panel-btn {{
  height: 28px;
  padding: 0 10px;
  border-radius: 7px;
  border: 0;
  background: var(--astmora-brand);
  color: #fff;
  font-size: 11.5px;
  cursor: pointer;
}}
""",
        encoding="utf-8",
    )

    if tier == "l0":
        (ui_dir / "entry.mjs").write_text(
            f"""/**
 * {name} — L0 纯前端零 iframe 原生应用（APP.yaml）
 */

const STORAGE_KEY = 'items';

export function mount(container, sdk) {{
  let items = [];
  let version = 0;
  let disposed = false;

  const root = document.createElement('div');
  root.className = '{prefix}-root';
  const wrap = document.createElement('div');
  wrap.className = '{prefix}-wrap';

  const headerCard = document.createElement('div');
  headerCard.className = '{prefix}-card {prefix}-header';
  const titleWrap = document.createElement('div');
  const h1 = document.createElement('h1');
  h1.className = '{prefix}-title';
  h1.textContent = '{name}';
  const sub = document.createElement('p');
  sub.className = '{prefix}-sub';
  sub.textContent = `原生工作台应用 · 数据主机：${{sdk.plugin.hostBase || 'local'}}`;
  titleWrap.append(h1, sub);
  headerCard.append(titleWrap);

  const formCard = document.createElement('div');
  formCard.className = '{prefix}-card {prefix}-row';
  const input = document.createElement('input');
  input.className = '{prefix}-input';
  input.placeholder = '输入一条记录并保存到主控主机…';
  const addBtn = document.createElement('button');
  addBtn.type = 'button';
  addBtn.className = '{prefix}-btn {prefix}-btn-primary';
  addBtn.textContent = '保存';
  formCard.append(input, addBtn);

  const listCard = document.createElement('div');
  listCard.className = '{prefix}-card';

  wrap.append(headerCard, formCard, listCard);
  root.appendChild(wrap);
  container.appendChild(root);

  function render() {{
    listCard.innerHTML = '';
    if (!items.length) {{
      const empty = document.createElement('p');
      empty.className = '{prefix}-sub';
      empty.textContent = '暂无数据，请在上方添加一条记录。';
      listCard.appendChild(empty);
      return;
    }}
    for (const item of items) {{
      const row = document.createElement('div');
      row.className = '{prefix}-item';
      const txt = document.createElement('span');
      txt.textContent = item.text;
      const sendBtn = document.createElement('button');
      sendBtn.type = 'button';
      sendBtn.className = '{prefix}-btn';
      sendBtn.textContent = '插入对话';
      sendBtn.addEventListener('click', () => sdk.chat.insertContext(item.text));
      row.append(txt, sendBtn);
      listCard.appendChild(row);
    }}
  }}

  async function load() {{
    const entry = await sdk.storage.get(STORAGE_KEY);
    if (disposed) return;
    items = entry && Array.isArray(entry.value) ? entry.value : [];
    version = entry ? Number(entry.version || 0) : 0;
    render();
  }}

  async function addItem() {{
    const text = input.value.trim();
    if (!text) return;
    input.value = '';
    const next = [{{ id: `i_${{Date.now()}}`, text }}, ...items];
    const saved = await sdk.storage.set(STORAGE_KEY, next, version);
    if (disposed) return;
    items = Array.isArray(saved.value) ? saved.value : next;
    version = Number(saved.version || version + 1);
    render();
  }}

  addBtn.addEventListener('click', () => void addItem());
  input.addEventListener('keydown', (e) => {{ if (e.key === 'Enter') void addItem(); }});
  const unsub = sdk.events.on((ev) => {{
    if (ev.event_type === 'plugin.data_changed' && ev.payload?.key === STORAGE_KEY) void load();
  }});
  void load();

  return () => {{
    disposed = true;
    unsub();
  }};
}}
""",
            encoding="utf-8",
        )
    else:
        (ui_dir / "entry.mjs").write_text(
            f"""/**
 * {name} — 零 iframe 原生工作台应用（配合主机后端 RPC）
 */

export function mount(container, sdk) {{
  let disposed = false;

  const root = document.createElement('div');
  root.className = '{prefix}-root';
  const wrap = document.createElement('div');
  wrap.className = '{prefix}-wrap';

  const header = document.createElement('div');
  header.className = '{prefix}-card {prefix}-header';
  const titleWrap = document.createElement('div');
  const h1 = document.createElement('h1');
  h1.className = '{prefix}-title';
  h1.textContent = '{name}';
  const sub = document.createElement('p');
  sub.className = '{prefix}-sub';
  sub.textContent = `原生工作台应用 · 后端运行于主机：${{sdk.plugin.hostBase || 'local'}}`;
  titleWrap.append(h1, sub);

  const pingBtn = document.createElement('button');
  pingBtn.type = 'button';
  pingBtn.className = '{prefix}-btn {prefix}-btn-primary';
  pingBtn.textContent = '调用主机 RPC (ping)';
  header.append(titleWrap, pingBtn);

  const output = document.createElement('pre');
  output.className = '{prefix}-card';
  output.textContent = '等待调用主机后端…';

  wrap.append(header, output);
  root.appendChild(wrap);
  container.appendChild(root);

  async function callPing() {{
    try {{
      const res = await sdk.rpc.call('ping', {{ from: sdk.plugin.id }});
      if (!disposed) output.textContent = JSON.stringify(res, null, 2);
    }} catch (err) {{
      if (!disposed) sdk.ui.toast(`RPC 调用失败：${{err?.message || err}}`, 'error');
    }}
  }}

  pingBtn.addEventListener('click', () => void callPing());
  void callPing();

  return () => {{
    disposed = true;
  }};
}}
""",
            encoding="utf-8",
        )

    (ui_dir / "panel.mjs").write_text(
        f"""/**
 * {name} — 右侧工作台原生快捷面板
 */

export function mount(container, sdk) {{
  const root = document.createElement('div');
  root.className = '{prefix}-panel';

  const card = document.createElement('div');
  card.className = '{prefix}-panel-card';
  const ctxLine = document.createElement('div');
  card.appendChild(ctxLine);

  const btn = document.createElement('button');
  btn.type = 'button';
  btn.className = '{prefix}-panel-btn';
  btn.textContent = '向当前对话发送快捷上下文';
  btn.addEventListener('click', () => {{
    sdk.chat.insertContext(`[{name}] 来自主机 ${{sdk.plugin.hostBase || 'local'}} 的上下文`);
    sdk.ui.toast('已插入到聊天输入框', 'success');
  }});

  root.append(card, btn);
  container.appendChild(root);

  const renderCtx = (ctx) => {{
    ctxLine.textContent = `当前 Agent：${{ctx?.agentId || '未选择'}} · 数据主机：${{ctx?.hostBase || 'local'}}`;
  }};
  renderCtx(sdk.context.get());
  const unsub = sdk.context.onChange(renderCtx);

  return () => {{
    unsub();
  }};
}}
""",
        encoding="utf-8",
    )

    if tier == "l0":
        app_yaml = f"""schema_version: 1
id: {app_id}
name: {name}
version: 1.0.0
category: {category}
tags:
  - native-esm
  - app
license: Apache-2.0
icon: {icon}
description: {name}（L0 纯前端零 iframe 原生工作台应用，代码自动 P2P 同步，数据保存在主控主机）。
ui:
  url: ""
  ui_module: ui/entry.mjs
  title: {name}
  icon: {icon}
  open_mode: embed
  show_in_sidebar: true
  app_chrome: true
  accent_color: "#20744a"
  bridge_scopes:
    - storage
    - chat:compose
    - ui:statusbar
contributes:
  commands:
    - id: open-main
      title: 打开{name}
      category: {name}
      action:
        type: open_ui
  workbench_panels:
    - id: quick
      title: {name}
      icon: {icon}
      ui_module: ui/panel.mjs
      default_width: 380
      bridge_scopes:
        - storage
        - chat:compose
compatibility:
  min_core_version: 0.1.0
"""
    elif tier == "l1":
        scripts_dir = target_dir / "scripts"
        scripts_dir.mkdir(parents=True, exist_ok=True)
        if lang == "node":
            rpc_script = "scripts/rpc.mjs"
            (scripts_dir / "rpc.mjs").write_text(
                """#!/usr/bin/env node
import fs from 'node:fs';
import path from 'node:path';

const chunks = [];
for await (const chunk of process.stdin) chunks.push(chunk);
const req = JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}');
const method = String(req.method || '').trim();
const params = req.params || {};
const dataDir = String(req.data_dir || process.env.ASTMORA_APP_DATA_DIR || process.env.ASTMORA_PLUGIN_DATA_DIR || '.');

const methods = {
  ping() {
    return {
      pong: true,
      app_id: req.app_id || req.plugin_id || process.env.ASTMORA_APP_ID || process.env.ASTMORA_PLUGIN_ID || '',
      data_dir_ready: fs.existsSync(dataDir),
      echo: params,
    };
  },
  save_note() {
    const file = path.join(dataDir, 'notes.json');
    const list = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : [];
    const item = { id: `n_${Date.now()}`, text: String(params.text || '').trim() };
    list.unshift(item);
    fs.writeFileSync(file, JSON.stringify(list, null, 2));
    return { item, count: list.length };
  },
};

const fn = methods[method];
if (!fn) {
  process.stdout.write(`${JSON.stringify({ ok: false, error: `Unknown method: ${method}` })}\\n`);
} else {
  try {
    process.stdout.write(`${JSON.stringify({ ok: true, result: await fn() })}\\n`);
  } catch (err) {
    process.stdout.write(`${JSON.stringify({ ok: false, error: err instanceof Error ? err.message : String(err) })}\\n`);
  }
}
""",
                encoding="utf-8",
            )
        else:
            rpc_script = "scripts/rpc.py"
            (scripts_dir / "rpc.py").write_text(
                """#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path


def handle(method: str, params: dict, ctx: dict) -> dict:
    if method == "ping":
        return {
            "pong": True,
            "app_id": ctx["app_id"],
            "data_dir_ready": Path(ctx["data_dir"]).exists(),
            "echo": params,
        }
    if method == "save_note":
        store = Path(ctx["data_dir"]) / "notes.json"
        items = json.loads(store.read_text(encoding="utf-8")) if store.is_file() else []
        item = {"text": str(params.get("text") or "").strip()}
        items.insert(0, item)
        store.write_text(json.dumps(items, ensure_ascii=False, indent=2), encoding="utf-8")
        return {"item": item, "count": len(items)}
    raise ValueError(f"Unknown RPC method: {method}")


def main() -> None:
    req = json.loads(sys.stdin.read() or "{}")
    ctx = {
        "app_id": req.get("app_id") or req.get("plugin_id") or os.environ.get("ASTMORA_APP_ID") or os.environ.get("ASTMORA_PLUGIN_ID", ""),
        "config": req.get("config") or {},
        "data_dir": req.get("data_dir") or os.environ.get("ASTMORA_APP_DATA_DIR") or os.environ.get("ASTMORA_PLUGIN_DATA_DIR", "."),
    }
    try:
        res = handle(str(req.get("method") or "").strip(), req.get("params") or {}, ctx)
        sys.stdout.write(json.dumps({"ok": True, "result": res}, ensure_ascii=False) + "\\n")
    except Exception as exc:
        sys.stdout.write(json.dumps({"ok": False, "error": str(exc)}, ensure_ascii=False) + "\\n")


if __name__ == "__main__":
    main()
""",
                encoding="utf-8",
            )

        (target_dir / "SKILL.md").write_text(
            f"# {name}\n\n本应用提供主机端 `{rpc_script}` 按需 RPC 能力，所有数据保存在主控主机 `${{DATA_DIR}}`。\n",
            encoding="utf-8",
        )
        app_yaml = f"""schema_version: 1
id: {app_id}
name: {name}
version: 1.0.0
category: {category}
tags:
  - native-esm
  - script-rpc
license: Apache-2.0
icon: {icon}
description: {name}（L1 零 iframe 原生工作台应用 + 主机端按需 script_rpc 后端）。
ui:
  url: ""
  ui_module: ui/entry.mjs
  title: {name}
  icon: {icon}
  open_mode: embed
  show_in_sidebar: true
  app_chrome: true
  accent_color: "#20744a"
  bridge_scopes:
    - rpc
    - storage
    - chat:compose
contributes:
  commands:
    - id: open-main
      title: 打开{name}
      category: {name}
      action:
        type: open_ui
    - id: ping-backend
      title: 测试{name}后端连通性
      category: {name}
      action:
        type: rpc
        method: ping
  workbench_panels:
    - id: quick
      title: {name}
      icon: {icon}
      ui_module: ui/panel.mjs
      default_width: 380
      bridge_scopes:
        - rpc
        - storage
        - chat:compose
runtime:
  kind: script_rpc
  rpc_script: {rpc_script}
  timeout_secs: 15
agent:
  guide: SKILL.md
permissions:
  filesystem_write: plugin_data_only
  exec_scripts: true
compatibility:
  min_core_version: 0.1.0
"""
    else:
        scripts_dir = target_dir / "scripts"
        scripts_dir.mkdir(parents=True, exist_ok=True)
        if lang == "python":
            shutil.copy2(SDK_ROOT / "server" / "python_sdk.py", scripts_dir / "_astmora_app_sdk.py")
            runtime_cmd = "python3"
            runtime_entry = "scripts/server.py"
            (scripts_dir / "server.py").write_text(
                f"""#!/usr/bin/env python3
\"\"\"{name} — L2 受管常驻服务（基于 @astmora/app-sdk Python SDK，自动提供 /health /rpc /mcp）\"\"\"

import json
from pathlib import Path
from _astmora_app_sdk import McpTool, serve_http_app


def _items_file(data_dir: str) -> Path:
    root = Path(data_dir or ".")
    root.mkdir(parents=True, exist_ok=True)
    return root / "items.json"


def list_items(_params: dict, ctx) -> dict:
    fp = _items_file(ctx.env.data_dir)
    items = json.loads(fp.read_text(encoding="utf-8")) if fp.is_file() else []
    return {{"items": items, "count": len(items)}}


def add_item(params: dict, ctx) -> dict:
    title = str(params.get("title") or "").strip()
    if not title:
        raise ValueError("title 不能为空")
    fp = _items_file(ctx.env.data_dir)
    items = json.loads(fp.read_text(encoding="utf-8")) if fp.is_file() else []
    item = {{"id": f"item_{{len(items) + 1}}", "title": title}}
    items.insert(0, item)
    fp.write_text(json.dumps(items, ensure_ascii=False, indent=2), encoding="utf-8")
    return {{"item": item, "count": len(items)}}


if __name__ == "__main__":
    serve_http_app(
        name="{app_id}",
        version="1.0.0",
        rpc={{
            "ping": lambda params, ctx: {{"pong": True, "app_id": ctx.env.app_id or "{app_id}", "echo": params}},
            "list_items": list_items,
            "add_item": add_item,
        }},
        mcp_tools=[
            McpTool(
                name="{mcp_prefix}_list_items",
                description="列出{name}在主控主机保存的条目",
                input_schema={{"type": "object", "properties": {{}}}},
                handler=list_items,
            ),
            McpTool(
                name="{mcp_prefix}_add_item",
                description="向{name}添加一条新记录",
                input_schema={{
                    "type": "object",
                    "required": ["title"],
                    "properties": {{"title": {{"type": "string", "description": "记录标题"}}}},
                }},
                handler=add_item,
            ),
        ],
    )
""",
                encoding="utf-8",
            )
        else:
            shutil.copy2(SDK_ROOT / "server" / "node.mjs", scripts_dir / "_astmora_app_sdk.mjs")
            runtime_cmd = "node"
            runtime_entry = "scripts/server.mjs"
            (scripts_dir / "server.mjs").write_text(
                f"""#!/usr/bin/env node
/**
 * {name} — L2 受管常驻服务（基于 @astmora/app-sdk Node SDK，自动提供 /health /rpc /mcp）
 */
import fs from 'node:fs';
import path from 'node:path';
import {{ defineHttpAppServer }} from './_astmora_app_sdk.mjs';

function readItems(dataDir) {{
  const file = path.join(dataDir || '.', 'items.json');
  return fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : [];
}}

function writeItems(dataDir, items) {{
  fs.mkdirSync(dataDir || '.', {{ recursive: true }});
  fs.writeFileSync(path.join(dataDir || '.', 'items.json'), JSON.stringify(items, null, 2));
}}

const listItems = (_params, ctx) => {{
  const items = readItems(ctx.env.dataDir);
  return {{ items, count: items.length }};
}};

const addItem = (params, ctx) => {{
  const title = String(params?.title || '').trim();
  if (!title) throw new Error('title 不能为空');
  const items = readItems(ctx.env.dataDir);
  const item = {{ id: `item_${{Date.now()}}`, title }};
  items.unshift(item);
  writeItems(ctx.env.dataDir, items);
  return {{ item, count: items.length }};
}};

const app = defineHttpAppServer({{
  name: '{app_id}',
  version: '1.0.0',
  rpc: {{
    ping: (params, ctx) => ({{ pong: true, app_id: ctx.env.appId || '{app_id}', echo: params }}),
    list_items: listItems,
    add_item: addItem,
  }},
  mcpTools: [
    {{
      name: '{mcp_prefix}_list_items',
      description: '列出{name}在主控主机保存的条目',
      inputSchema: {{ type: 'object', properties: {{}} }},
      handler: listItems,
    }},
    {{
      name: '{mcp_prefix}_add_item',
      description: '向{name}添加一条新记录',
      inputSchema: {{
        type: 'object',
        required: ['title'],
        properties: {{ title: {{ type: 'string', description: '记录标题' }} }},
      }},
      handler: addItem,
    }},
  ],
}});

await app.listen();
""",
                encoding="utf-8",
            )

        (target_dir / "SKILL.md").write_text(
            f"""---
name: {app_id}
description: "{name} 工作台应用，通过 `astmora app call {app_id} <method>` CLI 调用。"
tools:
  - read
  - bash
---

# {name}（`{app_id}` · Skill + CLI）

本应用通过统一安全 CLI 向智能体提供能力，状态持久化在主控主机 `${{DATA_DIR}}`：

```bash
astmora app methods {app_id}
astmora app call {app_id} list_items
astmora app call {app_id} add_item --json '{{"title":"示例条目"}}'
```
""",
            encoding="utf-8",
        )
        app_yaml = f"""schema_version: 1
id: {app_id}
name: {name}
version: 1.0.0
category: {category}
tags:
  - native-esm
  - http-service
  - skill-cli
license: Apache-2.0
icon: {icon}
description: {name}（L2 零 iframe 原生工作台应用 + 主机托管常驻服务，统一提供 /health /rpc 与 Skill + CLI 协同）。
ui:
  url: ""
  ui_module: ui/entry.mjs
  title: {name}
  icon: {icon}
  open_mode: embed
  show_in_sidebar: true
  app_chrome: true
  accent_color: "#20744a"
  bridge_scopes:
    - rpc
    - storage
    - chat:compose
    - ui:statusbar
contributes:
  commands:
    - id: open-main
      title: 打开{name}
      category: {name}
      action:
        type: open_ui
  workbench_panels:
    - id: quick
      title: {name}
      icon: {icon}
      ui_module: ui/panel.mjs
      default_width: 420
      bridge_scopes:
        - rpc
        - storage
        - chat:compose
runtime:
  kind: http_service
  command: {runtime_cmd}
  args:
    - {runtime_entry}
    - --port
    - "${{PORT}}"
    - --data-dir
    - "${{DATA_DIR}}"
  health_path: /health
  rpc_path: /rpc
  auto_start: true
  timeout_secs: 20
agent:
  guide: SKILL.md
  cli:
    name: {app_id}
    summary: astmora app call {app_id} <method> [--json '{{...}}']
  required_tools:
    - read
    - bash
permissions:
  network_domains:
    - "127.0.0.1"
  filesystem_write: plugin_data_only
  exec_scripts: true
compatibility:
  min_core_version: 0.1.0
"""

    (target_dir / "APP.yaml").write_text(app_yaml, encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description="Astmora Workbench App Scaffold & APP.yaml v1 Validator")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_init = sub.add_parser("init", help="Scaffold a standalone zero-iframe Workbench App (APP.yaml)")
    p_init.add_argument("target_dir", type=Path, help="Output directory for the new app")
    p_init.add_argument("--id", required=True, help="App ID slug (^[a-z0-9][a-z0-9_-]{1,62}$)")
    p_init.add_argument("--name", default="", help="Human display name")
    p_init.add_argument("--tier", choices=("l0", "l1", "l2"), default="l0", help="l0=pure UI, l1=script_rpc, l2=http_service+Skill+CLI")
    p_init.add_argument("--lang", choices=("node", "python"), default="node", help="Backend language for l1/l2")
    p_init.add_argument("--category", default="engineering", help="App category")
    p_init.add_argument("--icon", default="sparkles", help="Lucide icon key")
    p_init.add_argument("--force", action="store_true", help="Overwrite existing non-empty directory")

    p_val = sub.add_parser("validate", help="Validate one or more app directories against APP.yaml v1")
    p_val.add_argument("app_dirs", nargs="+", type=Path, help="Path(s) to app directories")
    p_val.add_argument("--strict", action="store_true", help="Fail on warnings as well as errors")
    p_val.add_argument("--json", action="store_true", help="Print JSON report")

    args = parser.parse_args()
    if args.cmd == "init":
        try:
            scaffold_app(
                args.target_dir,
                app_id=args.id.strip(),
                name=(args.name or args.id).strip(),
                tier=args.tier,
                lang=args.lang,
                category=args.category,
                icon=args.icon,
                force=args.force,
            )
        except Exception as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 1
        passed, report = validate_app(args.target_dir, strict=True)
        print(f"Created {args.tier.upper()} app `{args.id}` at {args.target_dir}")
        print(f"  tree_sha256: {report.get('tree_sha256')}")
        if not passed:
            print("WARNING: self-check reported issues:", file=sys.stderr)
            for f in report["findings"]:
                print(f"  [{f['severity'].upper()}] {f['rule']} ({f['file']}): {f['detail']}", file=sys.stderr)
            return 1
        print("  validation: PASS (strict)")
        return 0

    all_passed = True
    reports: list[dict[str, Any]] = []
    for app_dir in args.app_dirs:
        passed, report = validate_app(app_dir, strict=args.strict)
        all_passed = all_passed and passed
        reports.append(report)
        if not args.json:
            status = "PASS" if passed else "FAIL"
            print(f"[{status}] {report.get('app_id') or app_dir.name} v{report.get('version') or '?'}")
            if report.get("tree_sha256"):
                print(f"  tree_sha256 : {report['tree_sha256']}")
            for mod_rel, sha in (report.get("ui_module_sha256") or {}).items():
                print(f"  module_sha  : {mod_rel} -> {sha}")
            print(f"  summary     : {report['error_count']} error(s), {report['warning_count']} warning(s)")
            for f in report["findings"]:
                loc = f"{f['file']}:{f['line']}" if f.get("line") else f["file"]
                print(f"  [{f['severity'].upper()}] {f['rule']} ({loc}) — {f['detail']}")

    if args.json:
        print(json.dumps(reports[0] if len(reports) == 1 else reports, ensure_ascii=False, indent=2))
    return 0 if all_passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
