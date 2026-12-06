# astmora-core

纯 Rust 多智能体运行时内核，内置本地 CLI、交互式 Ratatui TUI 与 Headless JSONL RPC。**完全不包含 Web 服务端（`axum`）、前端界面、手机 App 或具体聊天渠道逻辑**，既可直接作为终端智能体独立运行，也可作为 Rust 库嵌入任意上层业务项目（如 `../astmora-app`）。

## 核心能力

- **大脑与外部代理层 (`src/llm/`)**：原生多协议 LLM（Chat Completions / Responses / Anthropic Messages）流式调用、厂商特性适配、SQLite 调用审计，以及统一纳管标准外部 ACP / CLI 专家代理（可通过 `~/.config/astmora/acp-agents.json` 自定义扩展）。
- **单脑多窗与异步上下文整理 (`src/runtime/`)**：前台主会话极轻决策、Fork 能力子会话隔离执行、0-Token 前置净化（自动摘除过期文件快照/折旧大图）、65% 软水位线触发 `intelligence-hub` 后台非阻塞异步压缩并原子热回写。
- **冷热分离存储 (`src/domain/`, `src/memory/`)**：热态唯一真相源走磁盘文件（`agent.json`、`sessions/*.json`、`domains/*/memory.md`、`agents/*/memory.md`），不可变聊天全量流水与 CJK FTS5 召回走 SQLite。
- **能力包与技能锻造 (`src/capability/`)**：开放 `SKILL.md` 渐进式披露、多层能力包叠加加载（支持业务包覆盖并自动继承内核内置 `session-compact`）、原生 stdio/HTTP MCP Client Pool 与中枢自主锻造验收。
- **4 大标准扩展插座 (`src/runtime/extensions.rs`, `src/runtime/mcp_bridge.rs`)**：
  1. `ToolProvider`：上层宿主注册领域原生工具（如手机控制、发消息、交互选择卡）；
  2. `RuntimeHook`：工具调用前后拦截/改参/拒绝、附加系统提示词、回合结束观察（承接安全审批、OS 沙箱与审计）；
  3. 多源叠加 `CapabilityRegistry`：`[业务能力目录, 内核内置能力目录]` 分层加载；
  4. 纯逻辑 `Runtime::handle_mcp_bridge_request`：零 Web 框架依赖的 JSON-RPC 2.0 MCP 桥接处理器。

## 快速使用（内置 CLI / TUI / RPC）

```bash
# 1. 启动交互式 TUI（零 Web 依赖，进程内直连内核）
cargo run -- tui
# 或直接（在终端 TTY 下默认进入 TUI）
cargo run

# 2. 单回合流式执行
cargo run -- run "检查当前目录结构并总结"

# 3. 查看状态 / 智能体 / 能力包
cargo run -- status
cargo run -- agents
cargo run -- packs

# 4. Headless JSONL RPC 模式（供外部程序或脚本驱动）
cargo run -- rpc
```

## 作为库被业务项目引用

在业务项目的 `Cargo.toml` 中关闭默认 `tui` feature，即可零界面依赖嵌入纯内核：

```toml
[dependencies]
astmora-core = { path = "../../astmora-core", default-features = false }
```

## 测试

```bash
cargo check --lib --no-default-features   # 验证纯库模式零 TUI/Web 依赖
cargo test                                # 运行全部内核、扩展插座与内置 TUI 测试
```
