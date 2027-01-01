# Zero-Trust Security & App Store Review Gates

Every Astmora Workbench App submitted to `astmora-apps` (via PR or in-app publish) MUST pass both:
1. `python3 scripts/astmora_app_tool.py validate <app-dir> --strict`
2. `python3 astmora-apps/tools/build_registry.py --check`

---

## 1. Hard Rejections (Automatic Gate Failures)

| Category | Forbidden Pattern | Safe Alternative |
| :--- | :--- | :--- |
| **UI Contract** | `ui.html_entry`, `<iframe>`, or declaring both `ui_module` and `url` | Use `ui.ui_module: ui/entry.mjs` (native) OR `ui.url: ${runtime.proxy_url}/...` (service) |
| **CSS Leakage** | Unscoped `*`, `html`, `body`, `button`, `input`, `table` selectors | Shadow DOM or `.app-<id>` prefixed selectors |
| **Symlinks** | Any symbolic link inside the app directory | Use real files only |
| **Secrets & Keys** | `sk-...`, `ghp_...`, `-----BEGIN PRIVATE KEY-----`, hardcoded passwords | Astmora Vault (`sdk.credentials`, `sdk.net.fetch` `{{secret:...}}`, `host.resolveCredential`) |
| **Personal Leakage** | `/home/<user>/`, `/Users/<user>/`, `C:\Users\<user>\`, personal emails | Use `${DATA_DIR}`, relative paths, or placeholder strings containing `example` |
| **Private Network IPs** | Hardcoded LAN/Tailscale host IPs (`10.x.x.x`, `192.168.x.x`, `100.64-127.x.x`) | User-configured endpoints or Vault hosts (`10.0.0.0/8` & `192.168.0.0/16` CIDR bases only for firewall docs) |
| **Dangerous Shell** | `curl ... \| sh`, `rm -rf /`, reading `~/.ssh/id_*` or `/etc/shadow` | Pure SDK/HTTP calls and scoped `${DATA_DIR}` I/O |
| **Prompt Injection** | Hidden BiDi/zero-width Unicode chars or prompt-override strings in `SKILL.md` | Clean UTF-8 markdown |
| **Runtime Artifacts** | `.data/`, `memory.md`, `agent.json`, `node_modules/`, `__pycache__/` | Keep state strictly in `${DATA_DIR}` outside the app bundle |

---

## 2. Compiled Apps SSOT Rule (`.build-manifest.json`)

If an app has compiled source under `astmora-apps/src/<app-id>/` (such as `astmora-studio`):
- Never hand-edit generated bundles in `apps/<app-id>/ui/` or `apps/<app-id>/scripts/server.mjs`.
- Always edit `src/<app-id>/` and rebuild via its `build.mjs` so `.build-manifest.json` SHA-256 checksums match `build_registry.py --check`.

---

## 3. Minimal Permissions & Least Privilege

- Declare ONLY the `ui.bridge_scopes` actually invoked in UI code.
- If your backend or `sdk.net.fetch` makes outbound HTTP calls, explicitly list allowed hostnames in `permissions.network_domains` (e.g. `["127.0.0.1", "api.github.com"]`).
- Bind L2 HTTP services strictly to `127.0.0.1:${PORT}` — never `0.0.0.0`.
- Prefer `permissions.filesystem_write: plugin_data_only` (or `none` for L0).

---

## 4. Pre-Submit Quality Checklist

- [ ] `validate --strict` reports **0 errors** (and no unexpected warnings).
- [ ] Works cleanly in **both Light and Dark** Astmora themes.
- [ ] Cleanup function returned from `mount(container, sdk)` tears down listeners/timers cleanly.
- [ ] Companion `SKILL.md` documents every `astmora app call <id> <method>` command (for L1/L2).
- [ ] Automated tests in `tests/` pass with zero external secrets required.
