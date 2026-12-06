# astmora-app

基于 [astmora-core](../astmora-core) 构建的多端 AI 工作台旗舰业务项目（Web / 桌面 Tauri / Android / 终端 CLI）。

## 目录结构

```text
astmora-app/
├── server/          # 业务服务端（依赖 ../../astmora-core）：REST/SSE、/ws、/api/files、/api/plugins
├── capabilities/    # 极简内核能力（0 内置业务包；业务插件、SOP 与角色模板均从 astmora-plugins 市场按需安装）
├── crates/hands/    # 跨端共享设备执行与远程 MCP 代理运行时
└── clients/         # 多端客户端：app (Web+Android) / desktop (Tauri) / cli (Ratatui 远程终端)
```

- 内核自带的 `session-compact` 能力包通过 `CapabilityRegistry::discover` 自动从 `astmora-core` 叠加加载，无需在本仓库重复维护。
- 开发期 `server/Cargo.toml` 直接通过本地路径引用 `astmora-core = { path = "../../astmora-core", default-features = false }`，修改内核后重新编译即可生效。

## 开发与测试

```bash
# 1. 运行服务端全量测试（含 HTTP/WS/文件接口、业务能力包+蓝图验收）
cd server && cargo test

# 2. 启动工作台后端（默认 127.0.0.1:8000）
cd server && cargo run --bin astmora-server

# 3. 启动 Web 前端（默认 :3000，代理至 :8000）
cd clients/app && npm run dev
```
