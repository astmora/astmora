# Astmora PM (`astmora-pm`)

Unified AI-collaborative project management plugin for **Astmora**, built with Rust + Axum + SQLite + Streamable HTTP MCP + Unified Plugin RPC + embedded zero-CDN HTML UI.

## Features

- **Unified Astmora Plugin Protocol** (works both as a **Marketplace Managed Plugin** via `astmora-plugins/plugins/astmora-pm` and as a **Standalone Remote Service**):
  - `GET /.well-known/astmora-plugin.json` — auto-discovery manifest with `mcp_url`, `rpc_url`, `ui_url`, `nav_entry`, `auth_type`, and VS Code-style `contributes` (`commands`, `/pm` slash command, right workbench panel, status bar, composer action)
  - `GET /health` — health and project count probe
  - `POST /mcp` — Streamable HTTP JSON-RPC 2.0 server exposing 12 PM tools (`pm_list_projects`, `pm_create_project`, `pm_list_items`, `pm_get_item`, `pm_create_item`, `pm_update_item`, `pm_add_comment`, `pm_list_milestones`, `pm_create_milestone`, `pm_list_testcases`, `pm_upsert_testcase`, `pm_project_summary`)
  - `POST /rpc` — unified plugin RPC endpoint proxied by `/api/plugins/astmora-pm/rpc`
  - `GET /ui` — responsive web app with dark/light theme, Kanban drag-and-drop, List view, Gantt timeline, Milestones, QA Test Cases, Analytics, and Item Detail Drawer
- **Two-way Astmora Autonomous Dispatch**:
  - `POST /api/items/{id}/dispatch` signs and forwards `work_item.dispatched` to `ASTMORA_SERVER_URL/api/plugins/external/astmora-pm/events` (`X-Astmora-Signature-256: sha256=<hex>`)
  - `POST /api/callbacks/job` verifies callback HMAC/Bearer credentials, appends completion comments, and moves completed items into `in_review`

## Usage Mode 1: Managed Marketplace Plugin (Recommended)

Build the binary once, then install **`astmora-pm`** directly from the Astmora Plugin Marketplace (`/plugins`):

```bash
cargo build --release --manifest-path astmora-pm/Cargo.toml
```

Astmora's generic `PluginRuntimeSupervisor` will automatically allocate a loopback port, initialize an isolated SQLite DB under `${DATA_DIR}/pm.db`, mount all 12 MCP tools, and wire sidebar UI, right workbench panel, `/pm` slash command, command palette, and status bar with zero manual setup.

## Usage Mode 2: Standalone Remote Service

```bash
cargo run --manifest-path astmora-pm/Cargo.toml -- \
  --bind 127.0.0.1:9100 \
  --db .astmora-pm/data.db \
  --seed-demo
```

Environment variables / CLI flags:
- `--bind` / `ASTMORA_PM_BIND` (defaults to `127.0.0.1:${ASTMORA_PLUGIN_PORT}` when managed, else `127.0.0.1:9100`)
- `--db` / `ASTMORA_PM_DB` (defaults to `${ASTMORA_PLUGIN_DATA_DIR}/pm.db` when managed, else `.astmora-pm/data.db`)
- `--public-url` / `ASTMORA_PM_PUBLIC_URL`
- `--token` / `ASTMORA_PM_TOKEN` (enables Bearer auth on `/mcp`, `/rpc`, and `/api/*`)
- `--astmora-url` / `ASTMORA_SERVER_URL`
- `--event-secret` / `ASTMORA_PM_EVENT_SECRET` (or Vault-injected `ASTMORA_PLUGIN_ASTMORA_PM_EVENT_SECRET`)
- `--default-agent` / `ASTMORA_PM_DEFAULT_AGENT` (or `ASTMORA_PLUGIN_CFG_DEFAULT_AGENT`)
- `--seed-demo` / `ASTMORA_PM_SEED_DEMO` (or `ASTMORA_PLUGIN_CFG_SEED_DEMO`)
