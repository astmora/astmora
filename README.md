# Astmora

Astmora is a self-hosted, multi-platform AI agent workbench built on a pure Rust runtime kernel. It combines single-brain multi-window execution, local-first Markdown + SQLite memory, zero-trust capability plugins, an asynchronous triad self-optimization loop, and TUN-less P2P mesh networking across Web, Desktop (Tauri), Android, and CLI/TUI.

## Repository Layout

| Directory | Role | Description |
| :--- | :--- | :--- |
| [`astmora-core`](./astmora-core) | Pure Rust Agent Kernel | Zero web/UI runtime kernel with multi-session execution, OS sandboxing (Linux Landlock / macOS Seatbelt / Windows Job Object), cold/hot memory, Span Trace, zero-trust `SKILL.md` capability registry, and built-in CLI/TUI/RPC |
| [`astmora-acp`](./astmora-acp) | ACP Runtime Library | Lightweight Agent Client Protocol (JSON-RPC 2.0 stdio) and standard CLI transport shared across server, CLI, and desktop |
| [`astmora-mesh`](./astmora-mesh) | P2P Mesh SDK | TUN-less user-space P2P networking (Ed25519 identity, Hub discovery, QUIC tunnels, resumable transfer) |
| [`astmora-hub`](./astmora-hub) | Self-Hosted Mesh Hub | Lightweight Axum control plane, SQLite WAL directory & auth, and embedded relay server |
| [`astmora-app`](./astmora-app) | Multi-Platform Workbench | Axum HTTP/WS server (`server/`), React 19 + Tailwind Web UI & Android Kotlin app (`clients/app/`), Tauri Desktop app (`clients/desktop/`), Ratatui CLI (`clients/cli/`), and device hands runtime (`crates/hands/`) |

Official community plugins, SOPs, and agent blueprints live in the companion marketplace repository: [astmora/astmora-plugins](https://github.com/astmora/astmora-plugins).

## Architecture

```text
                    ┌───────────────────────────┐
                    │       astmora-core        │
                    │  Runtime Kernel · Sandbox │
                    │  Memory · Capability SDK  │
                    └─────────────┬─────────────┘
                                  │
       ┌──────────────────────────┼──────────────────────────┐
       ▼                          ▼                          ▼
 astmora-acp                astmora-app                astmora-mesh
 (ACP stdio)      (Server :8000 · Web · Desktop       (QUIC P2P SDK)
                     Android · CLI · Triad)                  │
                                  │                          ▼
                                  ▼                    astmora-hub
                       astmora-plugins              (Self-hosted Relay
                    (Zero-Trust Marketplace)           & Directory)
```

## Quick Start

### Prerequisites

- Rust 1.88+ (`rustup`)
- Node.js 20+ and `pnpm` (or `npm`) for the Web UI
- Optional: Android SDK / JDK 21 for the Android client, Tauri prerequisites for Desktop

### 1. Run the Pure Kernel CLI / TUI

```bash
cd astmora-core
cargo run -- tui
```

### 2. Run the Full Workbench (Server + Web UI)

1. Copy [`.env.example`](./.env.example) to `.env` (or `~/.config/astmora/server.env`) and configure your LLM endpoint and API key.
2. Build the Web UI (embedded into `astmora-server` or served via Vite in dev mode):

```bash
cd astmora-app/clients/app
pnpm install
pnpm run build
```

3. Start the server (default `127.0.0.1:8000`):

```bash
cd astmora-app/server
cargo run --bin astmora-server
```

4. For frontend hot-reload development (`:3000` proxying to `:8000`):

```bash
cd astmora-app/clients/app
pnpm run dev
```

### 3. Self-Hosted Mesh Hub (Optional)

```bash
cd astmora-hub
cargo run --bin astmora-hub
```

Then point your server instances to it via `ASTMORA_HUB_URL`.

## Running Tests

```bash
# Pure kernel (library without UI + full tests)
cd astmora-core && cargo check --lib --no-default-features && cargo test

# ACP, Mesh, and Hub crates
cd astmora-acp && cargo test
cd astmora-mesh && cargo test
cd astmora-hub && cargo test

# Workbench server and CLI
cd astmora-app/server && cargo test
cd astmora-app/clients/cli && cargo test
```

## Contributing & Security

- Contributions are welcome — please read [CONTRIBUTING.md](./CONTRIBUTING.md).
- To report a security vulnerability privately, see [SECURITY.md](./SECURITY.md).

## License

Licensed under the [Apache License, Version 2.0](./LICENSE).
