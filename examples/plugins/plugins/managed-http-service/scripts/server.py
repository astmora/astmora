#!/usr/bin/env python3
"""Zero-dependency full-stack managed `http_service` plugin example for Astmora.

Implements:
  - GET  /health : liveness + bookmark count probe
  - GET  /ui     : self-contained responsive HTML UI (works in sidebar & right workbench panel)
  - GET  /api/bookmarks, POST /api/bookmarks, DELETE /api/bookmarks/<id>
  - POST /rpc    : Astmora unified plugin RPC gateway endpoint
  - POST /mcp    : Streamable HTTP JSON-RPC 2.0 MCP server (initialize, tools/list, tools/call)
"""

from __future__ import annotations

import argparse
import http.server
import json
import os
import sqlite3
import threading
import time
from pathlib import Path
from urllib.parse import parse_qs, urlparse


UI_HTML = """<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>团队书签库 · 托管全栈插件示例</title>
  <style>
    :root {
      color-scheme: light dark;
      --bg: #ffffff; --fg: #18181b; --card: #f8f9fa; --border: #e4e4e7;
      --muted: #71717a; --brand: #20744a; --danger: #dc2626;
    }
    @media (prefers-color-scheme: dark) {
      :root {
        --bg: #0f1115; --fg: #f4f4f5; --card: #181b22; --border: #272a33;
        --muted: #a1a1aa; --brand: #239956; --danger: #ef4444;
      }
    }
    * { box-sizing: border-box; }
    body {
      margin: 0; padding: 16px;
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
      background: var(--bg); color: var(--fg); font-size: 13px;
    }
    .wrap { max-width: 780px; margin: 0 auto; display: grid; gap: 12px; }
    .card {
      padding: 14px; border-radius: 12px;
      background: var(--card); border: 1px solid var(--border);
      display: grid; gap: 10px;
    }
    h1 { margin: 0; font-size: 15.5px; }
    .muted { color: var(--muted); font-size: 12px; }
    .row { display: flex; gap: 8px; flex-wrap: wrap; }
    input {
      flex: 1; min-width: 140px; height: 32px; padding: 0 10px;
      border-radius: 8px; border: 1px solid var(--border);
      background: var(--bg); color: var(--fg); font-size: 12.5px;
    }
    button {
      height: 32px; padding: 0 12px; border-radius: 8px; cursor: pointer;
      border: 1px solid var(--border); background: var(--bg); color: var(--fg);
      font-size: 12px;
    }
    button.primary { border: 0; background: var(--brand); color: #fff; font-weight: 500; }
    .item {
      display: flex; align-items: center; justify-content: space-between; gap: 10px;
      padding: 10px 12px; border-radius: 9px;
      background: var(--bg); border: 1px solid var(--border);
    }
    a { color: var(--brand); text-decoration: none; font-weight: 500; }
    a:hover { text-decoration: underline; }
    .tag {
      display: inline-block; padding: 1px 7px; border-radius: 999px;
      background: var(--card); border: 1px solid var(--border);
      font-size: 11px; color: var(--muted); margin-left: 6px;
    }
  </style>
</head>
<body>
  <div class="wrap">
    <div class="card">
      <h1>团队书签库（托管 HTTP + SQLite + MCP + RPC 示例）</h1>
      <div class="muted" id="meta">加载中…</div>
      <div class="row">
        <input id="title" placeholder="标题（如：Astmora 文档）" />
        <input id="url" placeholder="https://example.com" />
        <input id="tag" placeholder="标签（可选）" style="max-width:130px;" />
        <button id="addBtn" class="primary">添加书签</button>
      </div>
    </div>
    <div class="card">
      <div class="row">
        <input id="q" placeholder="搜索书签标题、链接或标签…" />
        <button id="refreshBtn">刷新</button>
      </div>
      <div id="list" style="display:grid;gap:8px;"></div>
    </div>
  </div>
  <script>
    const listEl = document.getElementById('list');
    const metaEl = document.getElementById('meta');
    const qEl = document.getElementById('q');
    const proxyPrefix = (typeof window.__ASTMORA_PLUGIN_PROXY_PREFIX__ === 'string'
      ? window.__ASTMORA_PLUGIN_PROXY_PREFIX__.replace(/\\/+$/, '')
      : ((window.location.pathname.match(/^(\\/api\\/plugins\\/[^/]+\\/app)(?:\\/|$)/) || [])[1] || ''));
    const apiPath = (p) => (proxyPrefix && p.startsWith('/') && !p.startsWith(proxyPrefix + '/') ? proxyPrefix + p : p);

    async function load() {
      const q = encodeURIComponent(qEl.value.trim());
      const res = await fetch(apiPath('/api/bookmarks' + (q ? '?q=' + q : '')));
      const data = await res.json();
      metaEl.textContent = '共 ' + data.bookmarks.length + ' 条书签 · 同一 SQLite 库同时通过 /mcp 暴露给 Agent';
      listEl.innerHTML = '';
      if (!data.bookmarks.length) {
        listEl.innerHTML = '<div class="muted" style="text-align:center;padding:16px 0;">暂无书签</div>';
        return;
      }
      data.bookmarks.forEach((b) => {
        const row = document.createElement('div');
        row.className = 'item';
        const left = document.createElement('div');
        const link = document.createElement('a');
        link.href = b.url;
        link.target = '_blank';
        link.rel = 'noopener noreferrer';
        link.textContent = b.title;
        const tag = document.createElement('span');
        tag.className = 'tag';
        tag.textContent = b.tag;
        const sub = document.createElement('div');
        sub.className = 'muted';
        sub.textContent = b.url;
        left.append(link, tag, sub);

        const del = document.createElement('button');
        del.textContent = '删除';
        del.style.color = 'var(--danger)';
        del.onclick = async () => {
          await fetch(apiPath('/api/bookmarks/' + encodeURIComponent(b.id)), { method: 'DELETE' });
          await load();
        };
        row.append(left, del);
        listEl.appendChild(row);
      });
    }

    document.getElementById('addBtn').onclick = async () => {
      const title = document.getElementById('title').value.trim();
      const url = document.getElementById('url').value.trim();
      const tag = document.getElementById('tag').value.trim();
      if (!title || !url) return;
      await fetch(apiPath('/api/bookmarks'), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ title, url, tag })
      });
      document.getElementById('title').value = '';
      document.getElementById('url').value = '';
      await load();
    };
    document.getElementById('refreshBtn').onclick = load;
    qEl.addEventListener('input', load);
    load();
  </script>
</body>
</html>
"""


class BookmarkStore:
    def __init__(self, db_path: Path, default_tag: str) -> None:
        db_path.parent.mkdir(parents=True, exist_ok=True)
        self.default_tag = default_tag or "general"
        self.lock = threading.Lock()
        self.conn = sqlite3.connect(str(db_path), check_same_thread=False)
        self.conn.row_factory = sqlite3.Row
        with self.lock:
            self.conn.execute(
                """
                CREATE TABLE IF NOT EXISTS bookmarks (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    url TEXT NOT NULL,
                    tag TEXT NOT NULL,
                    notes TEXT NOT NULL DEFAULT '',
                    created_at INTEGER NOT NULL
                )
                """
            )
            self.conn.commit()

    def list(self, q: str = "", tag: str = "") -> list[dict]:
        with self.lock:
            rows = self.conn.execute(
                "SELECT id, title, url, tag, notes, created_at FROM bookmarks ORDER BY created_at DESC"
            ).fetchall()
        out = [dict(r) for r in rows]
        if tag:
            tl = tag.lower()
            out = [b for b in out if b["tag"].lower() == tl]
        if q:
            ql = q.lower()
            out = [
                b
                for b in out
                if ql in b["title"].lower()
                or ql in b["url"].lower()
                or ql in b["tag"].lower()
                or ql in b["notes"].lower()
            ]
        return out

    def add(self, title: str, url: str, tag: str = "", notes: str = "") -> dict:
        t = title.strip()
        u = url.strip()
        if not t or not (u.startswith("http://") or u.startswith("https://")):
            raise ValueError("title 不能为空且 url 必须以 http:// 或 https:// 开头")
        item = {
            "id": f"bm_{int(time.time() * 1000)}",
            "title": t[:160],
            "url": u[:1024],
            "tag": (tag.strip() or self.default_tag)[:40],
            "notes": notes.strip()[:500],
            "created_at": int(time.time()),
        }
        with self.lock:
            self.conn.execute(
                "INSERT INTO bookmarks (id, title, url, tag, notes, created_at) VALUES (?, ?, ?, ?, ?, ?)",
                (
                    item["id"],
                    item["title"],
                    item["url"],
                    item["tag"],
                    item["notes"],
                    item["created_at"],
                ),
            )
            self.conn.commit()
        return item

    def delete(self, bid: str) -> bool:
        with self.lock:
            cur = self.conn.execute("DELETE FROM bookmarks WHERE id = ?", (bid.strip(),))
            self.conn.commit()
            return cur.rowcount > 0


MCP_TOOLS = [
    {
        "name": "bookmark_list",
        "description": "List or search saved team bookmarks",
        "inputSchema": {
            "type": "object",
            "properties": {
                "q": {"type": "string", "description": "Optional search keyword"},
                "tag": {"type": "string", "description": "Optional tag filter"},
            },
        },
    },
    {
        "name": "bookmark_add",
        "description": "Save a new bookmark with title, http(s) url, optional tag and notes",
        "inputSchema": {
            "type": "object",
            "required": ["title", "url"],
            "properties": {
                "title": {"type": "string"},
                "url": {"type": "string"},
                "tag": {"type": "string"},
                "notes": {"type": "string"},
            },
        },
    },
    {
        "name": "bookmark_delete",
        "description": "Delete a bookmark by id",
        "inputSchema": {
            "type": "object",
            "required": ["id"],
            "properties": {"id": {"type": "string"}},
        },
    },
]


def make_handler(store: BookmarkStore):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args) -> None:
            return

        def send_json(self, code: int, payload: dict) -> None:
            raw = json.dumps(payload, ensure_ascii=False).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def read_json(self) -> dict:
            length = int(self.headers.get("Content-Length", "0") or "0")
            body = self.rfile.read(length) if length > 0 else b"{}"
            parsed = json.loads(body.decode("utf-8") or "{}")
            return parsed if isinstance(parsed, dict) else {}

        def do_GET(self) -> None:
            parsed = urlparse(self.path)
            if parsed.path == "/health":
                items = store.list()
                self.send_json(
                    200,
                    {
                        "status": "ok",
                        "service": "managed-http-service",
                        "bookmarks": len(items),
                        "summary": f"书签库运行中 · 共 {len(items)} 条",
                    },
                )
                return
            if parsed.path in ("/", "/ui"):
                raw = UI_HTML.encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
                return
            if parsed.path == "/api/bookmarks":
                qs = parse_qs(parsed.query)
                q = (qs.get("q") or [""])[0]
                tag = (qs.get("tag") or [""])[0]
                self.send_json(200, {"ok": True, "bookmarks": store.list(q=q, tag=tag)})
                return
            self.send_json(404, {"ok": False, "error": "not found"})

        def do_DELETE(self) -> None:
            parsed = urlparse(self.path)
            if parsed.path.startswith("/api/bookmarks/"):
                bid = parsed.path[len("/api/bookmarks/") :]
                self.send_json(200, {"ok": True, "deleted": store.delete(bid)})
                return
            self.send_json(404, {"ok": False, "error": "not found"})

        def do_POST(self) -> None:
            parsed = urlparse(self.path)
            try:
                req = self.read_json()
            except Exception as exc:
                self.send_json(400, {"ok": False, "error": f"invalid JSON: {exc}"})
                return

            if parsed.path == "/api/bookmarks":
                try:
                    item = store.add(
                        title=str(req.get("title") or ""),
                        url=str(req.get("url") or ""),
                        tag=str(req.get("tag") or ""),
                        notes=str(req.get("notes") or ""),
                    )
                    self.send_json(201, {"ok": True, "bookmark": item})
                except ValueError as exc:
                    self.send_json(400, {"ok": False, "error": str(exc)})
                return

            if parsed.path == "/rpc":
                self.handle_rpc(req)
                return

            if parsed.path == "/mcp":
                self.handle_mcp(req)
                return

            self.send_json(404, {"ok": False, "error": "not found"})

        def handle_rpc(self, req: dict) -> None:
            method = str(req.get("method") or "").strip()
            params = req.get("params") if isinstance(req.get("params"), dict) else {}
            try:
                if method == "stats":
                    items = store.list()
                    self.send_json(
                        200,
                        {
                            "ok": True,
                            "result": {
                                "count": len(items),
                                "message": f"书签库当前共有 {len(items)} 条书签",
                            },
                        },
                    )
                elif method in ("list", "bookmark_list"):
                    items = store.list(
                        q=str(params.get("q") or ""), tag=str(params.get("tag") or "")
                    )
                    self.send_json(200, {"ok": True, "result": {"bookmarks": items}})
                elif method in ("add", "bookmark_add"):
                    item = store.add(
                        title=str(params.get("title") or ""),
                        url=str(params.get("url") or ""),
                        tag=str(params.get("tag") or ""),
                        notes=str(params.get("notes") or ""),
                    )
                    self.send_json(200, {"ok": True, "result": {"bookmark": item}})
                elif method in ("delete", "bookmark_delete"):
                    deleted = store.delete(str(params.get("id") or ""))
                    self.send_json(200, {"ok": True, "result": {"deleted": deleted}})
                else:
                    self.send_json(400, {"ok": False, "error": f"unknown rpc method: {method}"})
            except ValueError as exc:
                self.send_json(400, {"ok": False, "error": str(exc)})

        def handle_mcp(self, req: dict) -> None:
            rpc_id = req.get("id")
            method = str(req.get("method") or "")
            params = req.get("params") if isinstance(req.get("params"), dict) else {}
            if method == "initialize":
                self.send_json(
                    200,
                    {
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": {
                            "protocolVersion": "2024-11-05",
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "managed-http-service", "version": "1.0.0"},
                        },
                    },
                )
                return
            if method == "notifications/initialized":
                self.send_json(200, {"jsonrpc": "2.0", "id": rpc_id, "result": {}})
                return
            if method == "tools/list":
                self.send_json(
                    200,
                    {"jsonrpc": "2.0", "id": rpc_id, "result": {"tools": MCP_TOOLS}},
                )
                return
            if method == "tools/call":
                name = str(params.get("name") or "")
                args = params.get("arguments") if isinstance(params.get("arguments"), dict) else {}
                try:
                    if name == "bookmark_list":
                        data = {
                            "bookmarks": store.list(
                                q=str(args.get("q") or ""), tag=str(args.get("tag") or "")
                            )
                        }
                    elif name == "bookmark_add":
                        data = {
                            "bookmark": store.add(
                                title=str(args.get("title") or ""),
                                url=str(args.get("url") or ""),
                                tag=str(args.get("tag") or ""),
                                notes=str(args.get("notes") or ""),
                            )
                        }
                    elif name == "bookmark_delete":
                        data = {"deleted": store.delete(str(args.get("id") or ""))}
                    else:
                        raise ValueError(f"unknown tool: {name}")
                    self.send_json(
                        200,
                        {
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": {
                                "content": [
                                    {"type": "text", "text": json.dumps(data, ensure_ascii=False)}
                                ],
                                "isError": False,
                            },
                        },
                    )
                except Exception as exc:
                    self.send_json(
                        200,
                        {
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": {
                                "content": [{"type": "text", "text": str(exc)}],
                                "isError": True,
                            },
                        },
                    )
                return
            self.send_json(
                200,
                {
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": {"code": -32601, "message": f"method not found: {method}"},
                },
            )

    return Handler


def main() -> int:
    parser = argparse.ArgumentParser(description="Managed HTTP + MCP + RPC example plugin")
    parser.add_argument(
        "--port",
        type=int,
        default=int(os.environ.get("ASTMORA_PLUGIN_PORT") or "9200"),
    )
    parser.add_argument(
        "--db",
        default=str(
            Path(os.environ.get("ASTMORA_PLUGIN_DATA_DIR") or ".data-bookmarks") / "bookmarks.db"
        ),
    )
    args = parser.parse_args()

    default_tag = os.environ.get("ASTMORA_PLUGIN_CFG_DEFAULT_TAG") or "general"
    store = BookmarkStore(Path(args.db), default_tag)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", args.port), make_handler(store))
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
