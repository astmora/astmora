"""
@astmora/app-sdk — Zero-dependency Python (>=3.10) Backend SDK for Astmora Workbench Apps.

Drop-in single-file stdlib helper supporting both:
- L1 On-Demand Script Backend (`runtime.kind: script_rpc`) via `run_app_script_rpc(...)`
- L2 Managed Resident Service (`runtime.kind: http_service`) via `serve_http_app(...)`
  Automatically serves standard `/health`, `/rpc`, Streamable HTTP `/mcp` (JSON-RPC 2.0),
  Host Vault credential resolution, Mesh TCP forwarding, and realtime SSE event emission.
"""

from __future__ import annotations

import dataclasses
import json
import os
import re
import signal
import sys
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Callable

MAX_BODY_BYTES = 4 * 1024 * 1024
MCP_PROTOCOL_VERSION = "2025-03-26"


def _to_env_ident(raw: str) -> str:
    return re.sub(r"[^A-Za-z0-9]+", "_", (raw or "").strip()).strip("_").upper()


def _parse_cli_flag(argv: list[str], flag: str) -> str:
    for i, token in enumerate(argv):
        if token == flag and i + 1 < len(argv):
            return argv[i + 1]
        if token.startswith(f"{flag}="):
            return token[len(flag) + 1 :]
    return ""


@dataclasses.dataclass(frozen=True)
class AppRuntimeEnv:
    app_id: str
    app_dir: str
    data_dir: str
    port: int
    server_url: str
    api_base: str
    host_token: str
    _raw_env: dict[str, str] = dataclasses.field(default_factory=dict, repr=False)

    @property
    def plugin_id(self) -> str:
        return self.app_id

    @classmethod
    def from_env(
        cls,
        env: dict[str, str] | None = None,
        argv: list[str] | None = None,
    ) -> "AppRuntimeEnv":
        raw = dict(os.environ if env is None else env)
        args = sys.argv[1:] if argv is None else argv
        app_id = (raw.get("ASTMORA_APP_ID") or raw.get("ASTMORA_PLUGIN_ID") or "").strip()
        app_dir = (raw.get("ASTMORA_APP_DIR") or raw.get("ASTMORA_PLUGIN_DIR") or os.getcwd()).strip()
        data_dir = (
            _parse_cli_flag(args, "--data-dir")
            or raw.get("ASTMORA_APP_DATA_DIR")
            or raw.get("ASTMORA_PLUGIN_DATA_DIR")
            or ""
        ).strip()
        port_raw = (
            _parse_cli_flag(args, "--port")
            or raw.get("ASTMORA_APP_PORT")
            or raw.get("ASTMORA_PLUGIN_PORT")
            or "0"
        )
        try:
            port = int(port_raw)
        except ValueError:
            port = 0
        server_url = raw.get("ASTMORA_SERVER_URL", "http://127.0.0.1:8000").rstrip("/")
        api_base = (
            raw.get("ASTMORA_APP_API_BASE")
            or raw.get("ASTMORA_PLUGIN_API_BASE")
            or (f"{server_url}/api/plugins/{urllib.parse.quote(app_id, safe='')}" if app_id else "")
        ).rstrip("/")
        host_token = (raw.get("ASTMORA_APP_HOST_TOKEN") or raw.get("ASTMORA_PLUGIN_HOST_TOKEN") or "").strip()
        return cls(
            app_id=app_id,
            app_dir=app_dir,
            data_dir=data_dir,
            port=port,
            server_url=server_url,
            api_base=api_base,
            host_token=host_token,
            _raw_env=raw,
        )

    def get_config(self, key: str, default: str = "") -> str:
        ident = _to_env_ident(key)
        val = self._raw_env.get(f"ASTMORA_APP_CFG_{ident}") or self._raw_env.get(f"ASTMORA_PLUGIN_CFG_{ident}") or ""
        return val if val != "" else default

    def get_secret(self, key: str) -> str:
        if not self.app_id:
            return ""
        id_ident = _to_env_ident(self.app_id)
        key_ident = _to_env_ident(key)
        return self._raw_env.get(
            f"ASTMORA_APP_{id_ident}_{key_ident}",
            self._raw_env.get(f"ASTMORA_PLUGIN_{id_ident}_{key_ident}", ""),
        )


class AppHostClient:
    """Authenticated client for Host A runtime endpoints (Vault credentials, Mesh forward, SSE events)."""

    def __init__(self, runtime_env: AppRuntimeEnv) -> None:
        self.env = runtime_env

    def _post_json(self, url: str, body: dict[str, Any] | None = None, require_token: bool = True) -> dict[str, Any]:
        headers = {"Accept": "application/json", "Content-Type": "application/json"}
        if require_token:
            if not self.env.host_token:
                raise RuntimeError("ASTMORA_APP_HOST_TOKEN 未注入（仅受管 http_service 运行时可用）")
            headers["X-Astmora-Plugin-Host-Token"] = self.env.host_token
        data = b"" if body is None else json.dumps(body, ensure_ascii=False).encode("utf-8")
        req = urllib.request.Request(url, data=data, headers=headers, method="POST")
        try:
            with urllib.request.urlopen(req, timeout=15) as resp:
                parsed = json.loads(resp.read().decode("utf-8") or "{}")
                if parsed.get("ok") is False:
                    raise RuntimeError(parsed.get("error") or f"Host API failed ({resp.status})")
                return parsed
        except urllib.error.HTTPError as exc:
            err_body = exc.read().decode("utf-8", errors="replace")
            try:
                parsed = json.loads(err_body)
                msg = parsed.get("error") or err_body
            except Exception:
                msg = err_body or str(exc)
            raise RuntimeError(f"Host API HTTP {exc.code}: {msg}") from exc

    def resolve_credential(self, cred_id: str) -> dict[str, Any]:
        if not self.env.api_base:
            raise RuntimeError("ASTMORA_APP_API_BASE 未注入")
        quoted = urllib.parse.quote(cred_id.strip(), safe="")
        res = self._post_json(f"{self.env.api_base}/runtime/credentials/{quoted}/resolve", body=None, require_token=True)
        return res.get("credential") or res

    def open_mesh_forward(self, node_id: str, host: str, port: int) -> dict[str, Any]:
        if not self.env.api_base:
            raise RuntimeError("ASTMORA_APP_API_BASE 未注入")
        return self._post_json(
            f"{self.env.api_base}/runtime/mesh/forward",
            body={"node_id": node_id, "host": host, "port": int(port)},
            require_token=True,
        )

    def emit_event(self, event_type: str, payload: dict[str, Any] | None = None) -> dict[str, Any]:
        if not self.env.app_id:
            raise RuntimeError("ASTMORA_APP_ID 未注入")
        quoted = urllib.parse.quote(self.env.app_id, safe="")
        body = {"event_type": event_type, **(payload or {})}
        return self._post_json(
            f"{self.env.server_url}/api/plugins/external/{quoted}/events",
            body=body,
            require_token=False,
        )


@dataclasses.dataclass
class McpTool:
    name: str
    description: str
    input_schema: dict[str, Any]
    handler: Callable[[dict[str, Any], "HttpAppContext"], Any]


@dataclasses.dataclass
class HttpAppContext:
    env: AppRuntimeEnv
    host: AppHostClient


def create_http_app_server(
    *,
    name: str | None = None,
    version: str = "1.0.0",
    rpc: dict[str, Callable[[dict[str, Any], HttpAppContext], Any]] | None = None,
    rpc_schemas: dict[str, dict[str, Any]] | None = None,
    mcp_tools: list[McpTool] | None = None,
    on_health: Callable[[HttpAppContext], dict[str, Any]] | None = None,
    routes: Callable[[BaseHTTPRequestHandler, urllib.parse.ParseResult, HttpAppContext], bool] | None = None,
    env: AppRuntimeEnv | None = None,
    host: str = "127.0.0.1",
    port: int | None = None,
) -> ThreadingHTTPServer:
    runtime_env = env or AppRuntimeEnv.from_env()
    host_client = AppHostClient(runtime_env)
    ctx = HttpAppContext(env=runtime_env, host=host_client)
    server_name = name or runtime_env.app_id or "astmora-app"
    rpc_map = dict(rpc or {})
    rpc_schema_map = dict(rpc_schemas or {})
    tool_map = {t.name: t for t in (mcp_tools or [])}

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
            return

        def send_json(self, status: int, payload: Any) -> None:
            raw = json.dumps(payload, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(raw)

        def read_json(self) -> dict[str, Any]:
            length = int(self.headers.get("Content-Length") or "0")
            if length > MAX_BODY_BYTES:
                raise ValueError(f"Request body exceeds {MAX_BODY_BYTES} bytes limit")
            raw = self.rfile.read(length) if length > 0 else b""
            if not raw.strip():
                return {}
            return json.loads(raw.decode("utf-8"))

        def do_GET(self) -> None:  # noqa: N802
            parsed = urllib.parse.urlparse(self.path)
            if parsed.path == "/health":
                extra = on_health(ctx) if on_health else {}
                self.send_json(
                    200,
                    {
                        "status": "ok",
                        "app_id": runtime_env.app_id or server_name,
                        "name": server_name,
                        "version": version,
                        **(extra if isinstance(extra, dict) else {}),
                    },
                )
                return
            if routes and routes(self, parsed, ctx):
                return
            self.send_json(404, {"ok": False, "error": f"Not found: GET {parsed.path}"})

        def do_POST(self) -> None:  # noqa: N802
            parsed = urllib.parse.urlparse(self.path)
            if parsed.path == "/rpc":
                try:
                    body = self.read_json()
                except Exception as exc:
                    self.send_json(400, {"ok": False, "error": str(exc)})
                    return
                method = str(body.get("method") or "").strip()
                if method in ("rpc.methods", "__methods__"):
                    methods_list: list[dict[str, Any]] = []
                    seen: set[str] = set()
                    for m_name, meta in rpc_schema_map.items():
                        seen.add(m_name)
                        methods_list.append(
                            {
                                "name": m_name,
                                "description": str(meta.get("description") or ""),
                                "inputSchema": meta.get("inputSchema")
                                or meta.get("input_schema")
                                or {"type": "object", "properties": {}},
                            }
                        )
                    for m_name in rpc_map:
                        if m_name in seen:
                            continue
                        seen.add(m_name)
                        methods_list.append(
                            {
                                "name": m_name,
                                "description": "",
                                "inputSchema": {"type": "object", "properties": {}},
                            }
                        )
                    self.send_json(200, {"ok": True, "result": {"methods": methods_list}})
                    return
                fn = rpc_map.get(method)
                if fn is None and method in tool_map:
                    tool = tool_map[method]
                    fn = lambda p, c, _t=tool: _t.handler(p, c)  # noqa: E731
                if fn is None:
                    self.send_json(404, {"ok": False, "error": f"Unknown RPC method: {method}"})
                    return
                try:
                    result = fn(body.get("params") or {}, ctx)
                    self.send_json(200, {"ok": True, "result": result})
                except Exception as exc:
                    self.send_json(200, {"ok": False, "error": str(exc)})
                return

            if parsed.path == "/mcp":
                try:
                    body = self.read_json()
                except Exception as exc:
                    self.send_json(400, {"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": str(exc)}})
                    return
                req_id = body.get("id")
                method = str(body.get("method") or "")
                params = body.get("params") if isinstance(body.get("params"), dict) else {}

                if method == "notifications/initialized":
                    self.send_response(204)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                if method == "initialize":
                    self.send_json(
                        200,
                        {
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": {
                                "protocolVersion": MCP_PROTOCOL_VERSION,
                                "capabilities": {"tools": {}},
                                "serverInfo": {"name": server_name, "version": version},
                            },
                        },
                    )
                    return
                if method == "ping":
                    self.send_json(200, {"jsonrpc": "2.0", "id": req_id, "result": {}})
                    return
                if method == "tools/list":
                    self.send_json(
                        200,
                        {
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": {
                                "tools": [
                                    {
                                        "name": t.name,
                                        "description": t.description,
                                        "inputSchema": t.input_schema,
                                    }
                                    for t in tool_map.values()
                                ]
                            },
                        },
                    )
                    return
                if method == "tools/call":
                    tool_name = str(params.get("name") or "")
                    tool_args = params.get("arguments") if isinstance(params.get("arguments"), dict) else {}
                    tool = tool_map.get(tool_name)
                    if tool is None:
                        self.send_json(
                            200,
                            {
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "error": {"code": -32601, "message": f"Unknown MCP tool: {tool_name}"},
                            },
                        )
                        return
                    try:
                        out = tool.handler(tool_args, ctx)
                        text = out if isinstance(out, str) else json.dumps(out, ensure_ascii=False)
                        self.send_json(
                            200,
                            {
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": {"content": [{"type": "text", "text": text}], "isError": False},
                            },
                        )
                    except Exception as exc:
                        self.send_json(
                            200,
                            {
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": {"content": [{"type": "text", "text": str(exc)}], "isError": True},
                            },
                        )
                    return

                self.send_json(
                    200,
                    {
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {"code": -32601, "message": f"Unsupported MCP method: {method}"},
                    },
                )
                return

            if routes and routes(self, parsed, ctx):
                return
            self.send_json(404, {"ok": False, "error": f"Not found: POST {parsed.path}"})

    bind_port = runtime_env.port if port is None else int(port)
    return ThreadingHTTPServer((host, bind_port), Handler)


def serve_http_app(**kwargs: Any) -> None:
    """Starts a blocking spec-compliant L2 Astmora `http_service` app server with graceful SIGTERM shutdown."""
    httpd = create_http_app_server(**kwargs)

    def _stop(_signum: int, _frame: Any) -> None:
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, _stop)
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        httpd.server_close()


def run_app_script_rpc(
    methods: dict[str, Callable[[dict[str, Any], dict[str, Any]], Any]],
    *,
    stdin: Any = None,
    stdout: Any = None,
) -> None:
    """Runs a spec-compliant L1 on-demand `script_rpc` app handler (stdin JSON -> stdout JSON)."""
    inp = sys.stdin if stdin is None else stdin
    out = sys.stdout if stdout is None else stdout
    runtime_env = AppRuntimeEnv.from_env()
    raw = inp.read().strip()
    try:
        req = json.loads(raw) if raw else {}
    except Exception:
        out.write(json.dumps({"ok": False, "error": "Invalid JSON on stdin"}, ensure_ascii=False) + "\n")
        return

    method = str(req.get("method") or "").strip()
    fn = methods.get(method)
    if fn is None:
        out.write(json.dumps({"ok": False, "error": f"Unknown RPC method: {method}"}, ensure_ascii=False) + "\n")
        return

    try:
        result = fn(
            req.get("params") or {},
            {
                "app_id": req.get("app_id") or req.get("plugin_id") or runtime_env.app_id,
                "config": req.get("config") or {},
                "data_dir": req.get("data_dir") or runtime_env.data_dir,
                "env": runtime_env,
            },
        )
        out.write(json.dumps({"ok": True, "result": result}, ensure_ascii=False) + "\n")
    except Exception as exc:
        out.write(json.dumps({"ok": False, "error": str(exc)}, ensure_ascii=False) + "\n")
