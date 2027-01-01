# Contributing to Astmora Apps (`astmora-apps`)

Welcome! Anyone (humans and AI coding agents alike) can build and publish Astmora Workbench Apps.

## 1. Fastest Way: Co-Create with the `astmora-app-dev` Skill

Install the official cross-agent developer skill into Astmora Workbench, Claude Code, Codex,
Antigravity, or OpenCode in one command:

```bash
bash skills/astmora-app-dev/scripts/install-skill.sh
```

Then ask your AI assistant:
> "帮我开发一个 Astmora 工作台应用：……"

The skill automatically guides tier selection (`L0`/`L1`/`L2`/`Service`), scaffolding, zero-iframe
ESM UI with Astmora Design Tokens, companion `SKILL.md` for `astmora app call`, and strict validation.

## 2. Manual Quickstart

```bash
# 1. Scaffold a new app (L0 native UI, L1 script_rpc, or L2 http_service)
python3 tools/astmora_app_tool.py init apps/my-app --id my-app --name "My App" --tier l2 --lang node

# 2. Develop & preview locally by symlinking/copying to <astmora-workspace>/_ai/apps/my-app/

# 3. Validate your app strictly (0 errors required)
python3 tools/astmora_app_tool.py validate apps/my-app --strict

# 4. Run store-wide sanitization & regenerate registry.json
python3 tools/build_registry.py
```

## 3. Non-Negotiable Store Rules

- **Binary UI Contract**: Declare **either** `ui.ui_module: ui/entry.mjs` (native zero-iframe ESM) **or** `ui.url` (managed service proxy). Legacy `html_entry` / `<iframe>` is strictly forbidden.
- **CSS Isolation**: Use Shadow DOM or a unique root prefix (`.my-app-root ...`); never leak bare global selectors (`*`, `html`, `body`, `button`, `input`, `table`).
- **Zero-Trust Cleanliness**: No symlinks, no hardcoded secrets (`sk-...`, `ghp_...`, private keys), no personal home paths (`/home/...`, `/Users/...`), no private host IPs (`10.x.x.x`, `192.168.x.x`, `100.64-127.x.x`), and no runtime artifacts (`.data/`, `node_modules/`, `__pycache__/`).
- **Vault First**: Never send plaintext secrets to frontend JS — use `sdk.net.fetch({ credentialId, ... })` with `{{secret:<field>}}` or backend `host.resolveCredential(id)`.
- **Human + AI Co-Usability**: For L1/L2 apps, include a `SKILL.md` and `agent.cli` block in `APP.yaml` so Astmora agents can operate your app via `astmora app call <id> <method>`.
- **Compiled Apps**: If your app has source code under `src/<id>/`, always edit `src/<id>/` and run its `build.mjs` so `.build-manifest.json` stays in sync.

## 4. Submitting Your App

Choose either channel:
1. **GitHub Pull Request**: Ensure CI (`verify-apps.yml`) passes (`validate --strict` + `build_registry.py --check` + tests) and include light/dark screenshots.
2. **In-App Publish**: Inside Astmora Workbench, open **应用 → 应用商店 → 发布本地应用** to submit straight into the Hub App Review queue.
