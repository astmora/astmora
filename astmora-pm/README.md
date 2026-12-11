# Astmora PM (`astmora-pm`)

Standalone external project management plugin for **Astmora**, built with Rust + Axum + SQLite + Streamable HTTP MCP + embedded zero-CDN HTML UI.

## Features

- **Astmora External Plugin Protocol**:
  - `GET /.well-known/astmora-plugin.json` — auto-discovery manifest with `mcp_url`, `ui_url`, `nav_entry`, and `auth_type`
  - `GET /health` — health and project count probe
  - `POST /mcp` — Streamable HTTP JSON-RPC 2.0 server exposing 12 PM tools (`pm_list_projects`, `pm_create_project`, `pm_list_items`, `pm_get_item`, `pm_create_item`, `pm_update_item`, `pm_add_comment`, `pm_list_milestones`, `pm_create_milestone`, `pm_list_testcases`, `pm_upsert_testcase`, `pm_project_summary`)
  - `GET /ui` — responsive web app with dark/light theme, Kanban drag-and-drop, List view, Gantt timeline, Milestones, QA Test Cases, Analytics, and Item Detail Drawer
- **Two-way Astmora Autonomous Dispatch**:
  - `POST /api/items/{id}/dispatch` signs and forwards `work_item.dispatched` to `ASTMORA_SERVER_URL/api/plugins/external/astmora-pm/events` (`X-Astmora-Signature-256: sha256=<hex>`)
  - `POST /api/callbacks/job` verifies callback HMAC/Bearer credentials, appends completion comments, and moves completed items into `in_review`

## Quick Start

```bash
cargo run --manifest-path astmora-pm/Cargo.toml -- \
  --bind 127.0.0.1:9100 \
  --db .astmora-pm/data.db \
  --seed-demo
```

Environment variables / CLI flags:
- `--bind` / `ASTMORA_PM_BIND` (default `127.0.0.1:9100`)
- `--db` / `ASTMORA_PM_DB` (default `.astmora-pm/data.db`)
- `--public-url` / `ASTMORA_PM_PUBLIC_URL`
- `--token` / `ASTMORA_PM_TOKEN` (enables Bearer auth on `/mcp` and `/api/*`)
- `--astmora-url` / `ASTMORA_SERVER_URL`
- `--event-secret` / `ASTMORA_PM_EVENT_SECRET`
- `--seed-demo` / `ASTMORA_PM_SEED_DEMO`
