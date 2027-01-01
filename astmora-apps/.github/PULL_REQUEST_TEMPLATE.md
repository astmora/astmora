## App Summary

- **App ID**: `<id>`
- **App Type / Tier**: `[ ] L0 Native UI` / `[ ] L1 Native + script_rpc` / `[ ] L2 Native + http_service` / `[ ] Service App`
- **What does it do?**:

## Permissions & Security Declaration

- **Bridge Scopes (`ui.bridge_scopes`)**:
- **Outbound Network Domains (`permissions.network_domains`)**:
- **Vault Credentials Used**: (None / Metadata-only / Server-side `resolveCredential`)

## Pre-Submit Checklist

- [ ] `python3 tools/astmora_app_tool.py validate apps/<id> --strict` passes with **0 errors**
- [ ] `python3 tools/build_registry.py --check` passes cleanly
- [ ] Tested in **both Light and Dark** Astmora themes (no clipped inputs or low-contrast text)
- [ ] Companion `SKILL.md` + `agent.cli` documented (for L1/L2 apps)
- [ ] Automated unit/smoke tests under `apps/<id>/tests/` pass
- [ ] Attached light & dark screenshots below
