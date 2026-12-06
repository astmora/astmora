# Contributing to Astmora

Thank you for your interest in contributing to Astmora!

## Repository Boundaries

- **`astmora-core/`**: Pure Rust agent runtime kernel. Keep it free of web frameworks (`axum`, `tower-http`), frontend assets, or platform-specific channel code. Product integrations belong behind `ToolProvider` / `RuntimeHook` traits.
- **`astmora-acp/`**: Standard Agent Client Protocol (ACP) stdio & CLI runtime.
- **`astmora-mesh/` & `astmora-hub/`**: User-space P2P transport and self-hosted Hub control plane.
- **`astmora-app/`**: Workbench HTTP/WS server and Web / Desktop / Android / CLI clients.
- **Plugins, SOPs & Blueprints**: Contribute community packs to [`astmora/astmora-plugins`](https://github.com/astmora/astmora-plugins).

## Development Workflow

1. Fork the repository and create a feature branch from `main`.
2. Keep changes focused and add unit or integration tests for new behavior.
3. Verify builds and tests pass locally before opening a pull request:
   - `cd astmora-core && cargo check --lib --no-default-features && cargo test`
   - `cd astmora-app/server && cargo test`
   - `cd astmora-app/clients/cli && cargo test`
   - `cd astmora-app/clients/app && pnpm run build`
4. Never commit secrets, API keys, local `.env` files, personal IPs/hostnames, or runtime data directories (`.data/`, `vault/`).

## License

By contributing to Astmora, you agree that your contributions will be licensed under the [Apache License, Version 2.0](./LICENSE).
