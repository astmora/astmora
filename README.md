---
title: README
collection: "project:astmora"
authority: imported
updated_at: 2026-12-07T22:29:46.722406531+00:00
---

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

### ⚡ 5 分钟最短路径（中文速通）

> 目标：从 clone 到跑通首条对话，全程不超过 5 分钟、没有任何「不知道下一步」的时刻。

**第 1 步 · 环境自检（约 30 秒）**

```bash
cd astmora-app/clients/cli
cargo run -- doctor
```

`astmora doctor` 会检查 Rust/Node 版本、`server.env` 关键项（密钥不回显）、端口占用（API 8000 / Web 3000）、服务端健康、Web 工作台就绪与 LLM 连通性。全部通过会输出绿色的「一切就绪」与 Web 工作台入口 URL；缺 `.env` 时会提示你复制模板：

```bash
cp .env.example ~/.config/astmora/server.env   # Linux/macOS
# Windows: copy .env.example %USERPROFILE%\.config\astmora\server.env
```

**第 2 步 · 配置模型渠道（约 2 分钟）**

编辑 `~/.config/astmora/server.env`，至少填这三项：

```env
ASTMORA_LLM_PROTOCOL=openai_chat       # openai_chat / openai_responses / anthropic_messages
ASTMORA_LLM_ENDPOINT=https://api.deepseek.com/v1   # 你的 LLM 服务端点
ASTMORA_LLM_MODEL=deepseek-chat
ASTMORA_LLM_API_KEY=你的密钥
```

> 没有 key？启动后打开 Web 工作台 →「设置 → 模型与引擎」，用 OpenAI / DeepSeek / Kimi 等预设一键接入（粘贴 key 即可）。

**第 3 步 · 构建 + 启动（约 2 分钟）**

```bash
cd astmora-app/clients/app && pnpm install && pnpm run build   # 构建内嵌 Web UI
cd ../../server && cargo run --bin astmora-server              # 启动服务（API :8000 + Web :3000）
```

启动日志会打印一行「Web 工作台已就绪: http://127.0.0.1:3000」。

**第 4 步 · 发出第一条对话（约 30 秒）**

浏览器打开 <http://127.0.0.1:3000>，进入工作台首页：

- 首次未配置模型时，首页/对话页顶部会出现「还没有配置模型渠道」引导横幅，点「去配置」直达预设页。
- 配置完成（或 `server.env` 已有模型）后横幅自动消失。
- 发消息遇到错误时会显示中文行动指引（例如「模型渠道未配置或密钥无效，请前往设置检查」），而不是底层报错。

> 端口说明：`:8000` 是 API 端口（`/health`、CLI / Android OTA 分发），Web 工作台在独立的 Web Access 监听器 `:3000`（默认启用；`ASTMORA_WEB_ACCESS=0` 可关闭，`ASTMORA_WEB_PORT` 可换端口）。误开 `:8000` 时根路径会返回 JSON 提示真实 Web 地址。

验证通过后，可选进阶：`astmora onboard` 一键初始化 + 多端配对、`astmora doctor --llm` 深测模型端点连通性。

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

3. Start the server (API on `127.0.0.1:8000` + Web workbench on `127.0.0.1:3000`, both started by default):

```bash
cd astmora-app/server
cargo run --bin astmora-server
```

The startup log prints `Web 工作台已就绪: http://127.0.0.1:3000`. Open <http://127.0.0.1:3000> in your browser to use the Web workbench (`:8000` is the API port only — hitting `/` there returns a JSON hint pointing to the real Web URL). Set `ASTMORA_WEB_ACCESS=0` to disable the web listener, or `ASTMORA_WEB_PORT=3001` to change its port.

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
