---
name: astmora-app-dev
description: >-
  Official developer & co-creation kit for building, validating, styling, and publishing BOTH
  Astmora Workbench Apps (APP.yaml v1, @astmora/app-sdk, zero-iframe native ESM UI, L0/L1/L2)
  AND Astmora Capability Plugins / Hooks / Blueprints (PLUGIN.yaml v2, astmora-plugins).
  Use whenever a user asks to create, scaffold, design, debug, test, validate, or publish an
  Astmora App, Plugin, Hook/Guard, or Specialist Agent Blueprint.
---

# Astmora App & Plugin Developer Kit (`astmora-app-dev`)

Build production-grade **Astmora Workbench Apps (`APP.yaml` v1)** and **Astmora Capability Plugins /
Hooks / Agent Blueprints (`PLUGIN.yaml` v2)** that adhere strictly to Astmora's dual-ecosystem
boundaries, Design System, and zero-trust security gates.

---

## 0. First Decision: App vs Plugin vs Blueprint (Non-Negotiable)

Before writing a single file, classify the request cleanly:

| Goal | Build What | Manifest & Runtime Dir | Store Repo | Validator |
| :--- | :--- | :--- | :--- | :--- |
| Visual UI for humans (+ optional `SKILL.md` & `astmora app call` for AI) | **Workbench App** | `APP.yaml` (v1) · `_ai/apps/<id>/` | `astmora-apps/apps/<id>/` | `astmora_app_tool.py validate --strict` |
| Headless AI workflow, SOP, Lifecycle Hook/Guard, or IM Channel | **Capability Plugin** | `PLUGIN.yaml` (v2) + `SKILL.md` · `_ai/plugins/<id>/` | `astmora-plugins/plugins/<id>/` | `astmora_plugin_tool.py validate --strict` |
| Reusable Specialist Agent Persona mounting plugins | **Agent Blueprint** | `<id>.yaml` · `_ai/blueprints/<id>.yaml` | `astmora-plugins/blueprints/<id>.yaml` | `astmora-plugins/tools/build_registry.py --check` |

> **For Plugins, Hooks, Channels, or Blueprints**: read [references/plugin-and-blueprint-spec.md](./references/plugin-and-blueprint-spec.md) and follow `astmora_plugin_tool.py init/validate --strict` + `astmora-plugins/tools/build_registry.py --check`.
> **For Workbench Apps**: follow the architecture boundaries & 5-step workflow below.

### Four Hard Architecture Boundaries

1. **App Self-Containment**: Every Workbench App lives in a single self-contained directory (`apps/<id>/` in `astmora-apps`, `_ai/apps/<id>/` at runtime) containing `APP.yaml`, `ui/`, `scripts/`, `tests/`, and companion `SKILL.md`.
2. **Zero-Copy External AI Bridge**: An app's `scripts/` are executed exclusively by the Astmora host runtime (with Vault & `${DATA_DIR}` isolation). Its companion `SKILL.md` documents `astmora app call <id> <method>` and `astmora app methods <id>`; external AI tools only ever need that single `SKILL.md` — never copy backend scripts out of the app directory.
3. **Plugin vs App Store Separation**: Agent capability packages (including this `astmora-app-dev` kit) live as **Astmora Plugins** (`PLUGIN.yaml` + `SKILL.md`) in `astmora-plugins/plugins/<id>/` and `_ai/plugins/<id>/`; specialist agents live in `astmora-plugins/blueprints/<id>.yaml`. **Never** create a `skills/` folder inside `astmora-apps/`.
4. **Binary UI Contract**: `APP.yaml` v1 enforces **exactly two app types** — legacy `html_entry` (iframe HTML) is **strictly forbidden** and rejected by `validate --strict` and the App Store:

| Tier / Type | `APP.yaml` UI Entry | Backend (`runtime.kind`) | When to Choose |
| :--- | :--- | :--- | :--- |
| **L0 · Native UI** | `ui.ui_module: ui/entry.mjs` | None (`sdk.storage` KV on Host A) | Notes, calculators, dashboards, lightweight visualizers, pure client tools |
| **L1 · Native + Script RPC** | `ui.ui_module: ui/entry.mjs` | `script_rpc` (on-demand Python/Node script) | Local git/CLI wrappers, file processors, periodic checks, no daemon needed |
| **L2 · Native + Managed HTTP** | `ui.ui_module: ui/entry.mjs` | `http_service` (managed daemon on `${PORT}`) | Persistent DB/SQLite, SSH/DB pools, WebSocket/SSE streams, rich domain apps (`ops-studio`, `net-studio`) |
| **Service App** | `ui.url: ${runtime.proxy_url}/...` | `http_service` (or external URL) | Wrapping an existing full-stack Web app (`astmora-studio`, ComfyUI, Gitea, Grafana) |

> **Hard Constraint**: Declare **either** `ui.ui_module` **or** `ui.url` — never both, and never `html_entry`.

---

## 1. Standard 5-Step Co-Creation Workflow

Follow these 5 steps in order whenever creating or upgrading an Astmora Workbench App:

### Step 1 — Clarify Scope & Pick Tier (L0 / L1 / L2 / Service)
1. Confirm the app `id` (lowercase `^[a-z0-9][a-z0-9_-]{1,62}$`), display `name`, `category`, and target tier.
2. Decide minimal `ui.bridge_scopes` and `permissions.network_domains` up front (principle of least privilege — never request unused scopes).
3. Target installation path:
   - Local live preview inside Astmora Workbench: `<workspace>/_ai/apps/<id>/`
   - Open-source App Store submission: `astmora-apps/apps/<id>/`

### Step 2 — Scaffold with `astmora_app_tool.py`
Always generate the canonical skeleton first instead of hand-crafting boilerplate
(use `astmora-apps/tools/astmora_app_tool.py` or monorepo `scripts/astmora_app_tool.py`, or this bundle's `scripts/astmora_app_tool.py` when exported to an external AI tool):

```bash
# L0: Pure zero-iframe native ESM frontend
python3 astmora-apps/tools/astmora_app_tool.py init _ai/apps/<id> --id <id> --name "<名称>" --tier l0

# L1: Native ESM frontend + on-demand Python or Node script_rpc backend
python3 astmora-apps/tools/astmora_app_tool.py init _ai/apps/<id> --id <id> --name "<名称>" --tier l1 --lang python

# L2: Native ESM frontend + managed HTTP/RPC service + companion SKILL.md
python3 astmora-apps/tools/astmora_app_tool.py init _ai/apps/<id> --id <id> --name "<名称>" --tier l2 --lang node
```

### Step 3 — Implement UI, Backend, and Companion AI `SKILL.md`
Before writing code, consult the bundled references as needed:
- **`APP.yaml` schema & every allowed field**: read [references/app-yaml-schema.json](./references/app-yaml-schema.json)
- **`@astmora/app-sdk` frontend/Node/Python APIs**: read [references/sdk-api-reference.md](./references/sdk-api-reference.md)
- **Astmora unified Light/Dark/Jade design tokens & CSS isolation**: read [references/design-tokens.md](./references/design-tokens.md)
- **Zero-trust security & store review red lines**: read [references/security-and-review-gates.md](./references/security-and-review-gates.md)

**Implementation Must-Haves:**
1. **Zero-iframe Native ESM (`ui/entry.mjs`, optional `ui/panel.mjs`)**:
   - Export `mount(container, sdk)` returning a cleanup function (unsubscribing `sdk.events.on`, `sdk.theme.onChange`, timers, and DOM listeners).
   - Isolate ALL CSS using Shadow DOM (`container.attachShadow({ mode: 'open' })`) OR a unique root class prefix (e.g. `.my-app-root ...`). **Never** write bare global selectors (`*`, `html`, `body`, `button`, `input`, `table`).
   - Consume `--astmora-*` CSS variables and `sdk.theme.get()` / `sdk.theme.onChange(...)` so Light, Dark, and Ivory themes switch seamlessly with WCAG AA contrast (`>= 4.5:1`).
   - Never inject untrusted text with `innerHTML`; build DOM nodes via `textContent` or `el()` from `@astmora/app-sdk`.
2. **Backend (`scripts/server.mjs` or `scripts/server.py`, L1/L2)**:
   - Use bundled `_astmora_app_sdk.mjs` (`defineHttpAppServer` / `runAppScriptRpc`) or `_astmora_app_sdk.py` (`serve_http_app` / `run_app_script_rpc`).
   - Bind strictly to `127.0.0.1:${PORT}`, store persistent state ONLY inside `${DATA_DIR}`, and implement `/health` returning `{"ok": true}` and `/rpc` accepting `{ "method": "...", "params": {...} }`.
   - Never hardcode secrets; resolve user credentials from Astmora Vault via `host.resolveCredential(credId)` (backend) or `sdk.net.fetch({ credentialId, ... })` with `{{secret:<field>}}` placeholders (frontend).
3. **Human + AI Co-Usability (`SKILL.md` + `agent.cli`)**:
   - For every L1/L2 app, include `agent.guide: SKILL.md` and `agent.cli.name: <id>` in `APP.yaml`, and document every RPC method clearly in `SKILL.md` so any Astmora agent can invoke `astmora app call <id> <method> --json '{...}'`.
4. **Tests (`tests/`)**:
   - Add automated unit/smoke tests for backend RPC handlers and data invariants (no personal credentials or real private IPs in test fixtures!).

### Step 4 — Strict Validation & Smoke Test (Mandatory Gate)
Run strict validation and fix **every** error before presenting the app as done:

```bash
# 1. Strict APP.yaml + ESM + CSS + zero-trust + tree_sha256 check
python3 scripts/astmora_app_tool.py validate _ai/apps/<id> --strict

# 2. If submitting to astmora-apps store repo, run store sanitization & registry gate
python3 astmora-apps/tools/build_registry.py --check
```

Also verify:
- L1/L2 backend starts cleanly on an ephemeral `--port` with `--data-dir /tmp/test-<id>` and `/health` returns `200 {"ok": true}`.
- All `tests/` pass cleanly.

### Step 5 — Live Preview & Publish
- **Local Preview**: Place the app in `<workspace>/_ai/apps/<id>/`. Refresh Astmora Workbench (`Ctrl+R`) — the app appears immediately in Apps / Sidebar with live hot-reload on file edits.
- **In-App Publish**: Open **Apps → App Store → 发布本地应用** in Astmora Workbench to submit directly to the Hub App Review queue.
- **Open-Source PR**: Copy into `astmora-apps/apps/<id>/`, run `python3 astmora-apps/tools/build_registry.py`, and open a Pull Request following `astmora-apps/CONTRIBUTING.md`.

---

## 2. Built-in "App Builder" Specialist Mode

When acting as Astmora's built-in **应用工坊 (`app-builder`)** agent (see [templates/app-builder-agent.md](./templates/app-builder-agent.md)):
- **Write Scope Guard**: Only create or edit files inside `<workspace>/_ai/apps/<target-app-id>/` unless the user explicitly asks to publish into `astmora-apps/`.
- **Preview-First Iteration**: After `validate --strict` passes with 0 errors, summarize how to open the app in the sidebar and offer concrete next tweaks (layout, extra RPC actions, panel view, or one-click publish).
- **Never Ship Broken/Insecure Code**: Do not ask the user to preview an app that still has `validate --strict` errors, global CSS leaks, or hardcoded secrets.
